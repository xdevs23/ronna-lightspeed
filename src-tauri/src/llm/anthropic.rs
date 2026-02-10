use eventsource_stream::Eventsource;
use futures::stream::StreamExt;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::warn;

use super::LlmProvider;
use super::types::*;

const API_VERSION: &str = "2023-06-01";
const DEFAULT_BASE_URL: &str = "https://api.anthropic.com";

pub struct AnthropicProvider {
    client: Client,
    api_key: String,
    base_url: String,
}

impl AnthropicProvider {
    pub fn new(api_key: String, base_url: Option<String>) -> Self {
        Self {
            client: Client::new(),
            api_key,
            base_url: base_url.unwrap_or_else(|| DEFAULT_BASE_URL.to_string()),
        }
    }

    fn build_request_body(&self, request: &CompletionRequest, stream: bool) -> WireRequest {
        let (system, messages) = self.convert_messages(&request.messages);

        let tools: Vec<WireTool> = request
            .tools
            .iter()
            .map(|t| WireTool {
                name: t.name.clone(),
                description: t.description.clone(),
                input_schema: t.parameters.clone(),
            })
            .collect();

        WireRequest {
            model: request.model.clone(),
            max_tokens: request.max_tokens,
            system,
            messages,
            tools: if tools.is_empty() { None } else { Some(tools) },
            temperature: request.temperature,
            stream,
        }
    }

    fn convert_messages(&self, messages: &[Message]) -> (Option<String>, Vec<WireMessage>) {
        let mut system = None;
        let mut wire_messages = Vec::new();

        for msg in messages {
            if msg.role == Role::System {
                if let MessageContent::Text(text) = &msg.content {
                    system = Some(text.clone());
                }
                continue;
            }

            let role = match msg.role {
                Role::User => "user",
                Role::Assistant => "assistant",
                Role::System => unreachable!(),
            };

            let content = match &msg.content {
                MessageContent::Text(text) => {
                    WireContent::Array(vec![WireContentBlock::Text { text: text.clone() }])
                }
                MessageContent::Parts(parts) => {
                    WireContent::Array(parts.iter().map(|p| p.into()).collect())
                }
            };

            wire_messages.push(WireMessage {
                role: role.to_string(),
                content,
            });
        }

        (system, wire_messages)
    }

    fn parse_response(&self, wire: WireResponse) -> CompletionResponse {
        let content = wire
            .content
            .into_iter()
            .map(|block| match block {
                WireContentBlock::Text { text } => ContentPart::Text { text },
                WireContentBlock::ToolUse { id, name, input } => {
                    ContentPart::ToolUse { id, name, input }
                }
                WireContentBlock::ToolResult { tool_use_id, content } => {
                    ContentPart::ToolResult {
                        tool_use_id,
                        content,
                    }
                }
            })
            .collect();

        let stop_reason = match wire.stop_reason.as_deref() {
            Some("tool_use") => StopReason::ToolUse,
            Some("max_tokens") => StopReason::MaxTokens,
            _ => StopReason::EndTurn,
        };

        CompletionResponse {
            content,
            usage: Usage {
                input_tokens: wire.usage.input_tokens,
                output_tokens: wire.usage.output_tokens,
            },
            stop_reason,
        }
    }
}

impl LlmProvider for AnthropicProvider {
    async fn complete(&self, request: CompletionRequest) -> Result<CompletionResponse, LlmError> {
        let body = self.build_request_body(&request, false);

        let response = self
            .client
            .post(format!("{}/v1/messages", self.base_url))
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", API_VERSION)
            .json(&body)
            .send()
            .await?;

        if !response.status().is_success() {
            let status = response.status().as_u16();
            let text = response.text().await.unwrap_or_default();
            return Err(LlmError::Api {
                status,
                message: text,
            });
        }

        let wire: WireResponse = response.json().await?;
        Ok(self.parse_response(wire))
    }

    async fn stream(
        &self,
        request: CompletionRequest,
    ) -> Result<EventStream, LlmError> {
        let body = self.build_request_body(&request, true);

        let response = self
            .client
            .post(format!("{}/v1/messages", self.base_url))
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", API_VERSION)
            .json(&body)
            .send()
            .await?;

        if !response.status().is_success() {
            let status = response.status().as_u16();
            let text = response.text().await.unwrap_or_default();
            return Err(LlmError::Api {
                status,
                message: text,
            });
        }

        let byte_stream = response.bytes_stream();
        let event_stream = byte_stream.eventsource().filter_map(|result| async move {
            match result {
                Ok(event) => parse_sse_event(&event.data),
                Err(e) => {
                    warn!("SSE stream error: {e}");
                    Some(Err(LlmError::Stream(e.to_string())))
                }
            }
        });

        Ok(Box::pin(event_stream))
    }
}

fn parse_sse_event(data: &str) -> Option<Result<StreamEvent, LlmError>> {
    let value: Value = match serde_json::from_str(data) {
        Ok(v) => v,
        Err(e) => return Some(Err(LlmError::Json(e))),
    };

    let event_type = value["type"].as_str()?;

    match event_type {
        "content_block_delta" => {
            let delta_type = value["delta"]["type"].as_str()?;
            match delta_type {
                "text_delta" => {
                    let text = value["delta"]["text"].as_str()?.to_string();
                    Some(Ok(StreamEvent::TextDelta { text }))
                }
                "input_json_delta" => {
                    let json = value["delta"]["partial_json"].as_str()?.to_string();
                    Some(Ok(StreamEvent::ToolUseInputDelta { json }))
                }
                _ => None,
            }
        }
        "content_block_start" => {
            let block_type = value["content_block"]["type"].as_str()?;
            if block_type == "tool_use" {
                let id = value["content_block"]["id"].as_str()?.to_string();
                let name = value["content_block"]["name"].as_str()?.to_string();
                Some(Ok(StreamEvent::ToolUseStart { id, name }))
            } else {
                None
            }
        }
        "content_block_stop" => Some(Ok(StreamEvent::ToolUseEnd)),
        "message_delta" => {
            let stop_reason = match value["delta"]["stop_reason"].as_str() {
                Some("tool_use") => StopReason::ToolUse,
                Some("max_tokens") => StopReason::MaxTokens,
                _ => StopReason::EndTurn,
            };
            let usage = Usage {
                input_tokens: 0,
                output_tokens: value["usage"]["output_tokens"].as_u64().unwrap_or(0) as u32,
            };
            Some(Ok(StreamEvent::MessageEnd { usage, stop_reason }))
        }
        _ => None,
    }
}

// --- Wire types for Anthropic API serialization ---

#[derive(Serialize)]
struct WireRequest {
    model: String,
    max_tokens: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<String>,
    messages: Vec<WireMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<WireTool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    stream: bool,
}

#[derive(Serialize)]
struct WireMessage {
    role: String,
    content: WireContent,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum WireContent {
    Text(String),
    Array(Vec<WireContentBlock>),
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum WireContentBlock {
    Text {
        text: String,
    },
    #[serde(rename = "tool_use")]
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    #[serde(rename = "tool_result")]
    ToolResult {
        tool_use_id: String,
        content: String,
    },
}

impl From<&ContentPart> for WireContentBlock {
    fn from(part: &ContentPart) -> Self {
        match part {
            ContentPart::Text { text } => WireContentBlock::Text { text: text.clone() },
            ContentPart::ToolUse { id, name, input } => WireContentBlock::ToolUse {
                id: id.clone(),
                name: name.clone(),
                input: input.clone(),
            },
            ContentPart::ToolResult {
                tool_use_id,
                content,
            } => WireContentBlock::ToolResult {
                tool_use_id: tool_use_id.clone(),
                content: content.clone(),
            },
        }
    }
}

#[derive(Serialize)]
struct WireTool {
    name: String,
    description: String,
    input_schema: Value,
}

#[derive(Deserialize)]
struct WireResponse {
    content: Vec<WireContentBlock>,
    stop_reason: Option<String>,
    usage: WireUsage,
}

#[derive(Deserialize)]
struct WireUsage {
    input_tokens: u32,
    output_tokens: u32,
}
