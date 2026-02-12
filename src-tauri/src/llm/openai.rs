use eventsource_stream::Eventsource;
use futures::stream::StreamExt;
use reqwest::Client;
use reqwest::header::{HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::warn;

use super::LlmProvider;
use super::types::*;

const DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";
const OPENROUTER_BASE_URL: &str = "https://openrouter.ai/api/v1";
const SSE_DONE: &str = "[DONE]";

pub struct OpenAiProvider {
    client: Client,
    api_key: String,
    base_url: String,
    extra_headers: HeaderMap,
}

impl OpenAiProvider {
    pub fn new(api_key: String, base_url: Option<String>) -> Self {
        Self::with_headers(api_key, base_url, DEFAULT_BASE_URL, HeaderMap::new())
    }

    pub fn openrouter(api_key: String, base_url: Option<String>) -> Self {
        let mut headers = HeaderMap::new();
        headers.insert("HTTP-Referer", HeaderValue::from_static("https://ronna.dev"));
        headers.insert("X-Title", HeaderValue::from_static("Ronna Lightspeed"));
        Self::with_headers(api_key, base_url, OPENROUTER_BASE_URL, headers)
    }

    fn with_headers(
        api_key: String,
        base_url: Option<String>,
        default_base: &str,
        extra_headers: HeaderMap,
    ) -> Self {
        Self {
            client: Client::new(),
            api_key,
            base_url: base_url.unwrap_or_else(|| default_base.to_string()),
            extra_headers,
        }
    }

    fn endpoint(&self) -> String {
        format!("{}/chat/completions", self.base_url)
    }

    fn build_request_body(&self, request: &CompletionRequest, stream: bool) -> WireRequest {
        let messages = self.convert_messages(&request.messages);

        let tools: Vec<WireTool> = request
            .tools
            .iter()
            .map(|t| WireTool {
                r#type: "function".to_string(),
                function: WireFunction {
                    name: t.name.clone(),
                    description: t.description.clone(),
                    parameters: t.parameters.clone(),
                },
            })
            .collect();

        WireRequest {
            model: request.model.clone(),
            max_tokens: Some(request.max_tokens),
            messages,
            tools: if tools.is_empty() { None } else { Some(tools) },
            temperature: request.temperature,
            stream,
        }
    }

    fn convert_messages(&self, messages: &[Message]) -> Vec<WireMessage> {
        let mut wire_messages = Vec::new();

        for msg in messages {
            match &msg.content {
                MessageContent::Text(text) => {
                    let role = match msg.role {
                        Role::System => "system",
                        Role::User => "user",
                        Role::Assistant => "assistant",
                    };
                    wire_messages.push(WireMessage {
                        role: role.to_string(),
                        content: Some(text.clone()),
                        tool_calls: None,
                        tool_call_id: None,
                    });
                }
                MessageContent::Parts(parts) => {
                    let mut text_parts = Vec::new();
                    let mut tool_calls = Vec::new();
                    let mut tool_results = Vec::new();

                    for part in parts {
                        match part {
                            ContentPart::Text { text } => text_parts.push(text.clone()),
                            ContentPart::ToolUse { id, name, input } => {
                                tool_calls.push(WireToolCall {
                                    id: id.clone(),
                                    r#type: "function".to_string(),
                                    function: WireToolCallFunction {
                                        name: name.clone(),
                                        arguments: serde_json::to_string(input)
                                            .unwrap_or_default(),
                                    },
                                });
                            }
                            ContentPart::ToolResult {
                                tool_use_id,
                                content,
                            } => {
                                tool_results.push((tool_use_id.clone(), content.clone()));
                            }
                        }
                    }

                    if !text_parts.is_empty() || !tool_calls.is_empty() {
                        wire_messages.push(WireMessage {
                            role: "assistant".to_string(),
                            content: if text_parts.is_empty() {
                                None
                            } else {
                                Some(text_parts.join("\n"))
                            },
                            tool_calls: if tool_calls.is_empty() {
                                None
                            } else {
                                Some(tool_calls)
                            },
                            tool_call_id: None,
                        });
                    }

                    for (tool_call_id, content) in tool_results {
                        wire_messages.push(WireMessage {
                            role: "tool".to_string(),
                            content: Some(content),
                            tool_calls: None,
                            tool_call_id: Some(tool_call_id),
                        });
                    }
                }
            }
        }

        wire_messages
    }

    fn parse_response(&self, wire: WireResponse) -> Result<CompletionResponse, LlmError> {
        let choice = wire.choices.into_iter().next().ok_or_else(|| {
            LlmError::Api {
                status: 0,
                message: "no choices in response".to_string(),
            }
        })?;

        let mut content = Vec::new();

        if let Some(text) = choice.message.content
            && !text.is_empty()
        {
            content.push(ContentPart::Text { text });
        }

        if let Some(tool_calls) = choice.message.tool_calls {
            for tc in tool_calls {
                let input: Value =
                    serde_json::from_str(&tc.function.arguments).unwrap_or_else(|e| {
                        warn!(error = %e, raw = %tc.function.arguments, "malformed tool call arguments");
                        Value::Object(serde_json::Map::new())
                    });
                content.push(ContentPart::ToolUse {
                    id: tc.id,
                    name: tc.function.name,
                    input,
                });
            }
        }

        let stop_reason = match choice.finish_reason.as_deref() {
            Some("tool_calls") => StopReason::ToolUse,
            Some("length") => StopReason::MaxTokens,
            _ => StopReason::EndTurn,
        };

        Ok(CompletionResponse {
            content,
            usage: Usage {
                input_tokens: wire.usage.prompt_tokens,
                output_tokens: wire.usage.completion_tokens,
            },
            stop_reason,
        })
    }
}

impl LlmProvider for OpenAiProvider {
    async fn complete(&self, request: CompletionRequest) -> Result<CompletionResponse, LlmError> {
        let body = self.build_request_body(&request, false);

        let response = self
            .client
            .post(self.endpoint())
            .bearer_auth(&self.api_key)
            .headers(self.extra_headers.clone())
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
        self.parse_response(wire)
    }

    async fn stream(
        &self,
        request: CompletionRequest,
    ) -> Result<EventStream, LlmError> {
        let body = self.build_request_body(&request, true);

        let response = self
            .client
            .post(self.endpoint())
            .bearer_auth(&self.api_key)
            .headers(self.extra_headers.clone())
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
                Ok(event) => {
                    if event.data == SSE_DONE {
                        return None;
                    }
                    parse_sse_chunk(&event.data)
                }
                Err(e) => {
                    warn!("SSE stream error: {e}");
                    Some(Err(LlmError::Stream(e.to_string())))
                }
            }
        });

        Ok(Box::pin(event_stream))
    }
}

fn parse_sse_chunk(data: &str) -> Option<Result<StreamEvent, LlmError>> {
    let value: Value = match serde_json::from_str(data) {
        Ok(v) => v,
        Err(e) => return Some(Err(LlmError::Json(e))),
    };

    let choice = value["choices"].get(0)?;
    let delta = &choice["delta"];

    if let Some(content) = delta["content"].as_str()
        && !content.is_empty()
    {
        return Some(Ok(StreamEvent::TextDelta {
            text: content.to_string(),
        }));
    }

    if let Some(tool_calls) = delta["tool_calls"].as_array() {
        for tc in tool_calls {
            if let Some(name) = tc["function"]["name"].as_str() {
                let id = tc["id"].as_str().unwrap_or("").to_string();
                return Some(Ok(StreamEvent::ToolUseStart {
                    id,
                    name: name.to_string(),
                }));
            }
            if let Some(args) = tc["function"]["arguments"].as_str()
                && !args.is_empty()
            {
                return Some(Ok(StreamEvent::ToolUseInputDelta {
                    json: args.to_string(),
                }));
            }
        }
    }

    if let Some(reason) = choice["finish_reason"].as_str() {
        let stop_reason = match reason {
            "tool_calls" => StopReason::ToolUse,
            "length" => StopReason::MaxTokens,
            _ => StopReason::EndTurn,
        };
        return Some(Ok(StreamEvent::MessageEnd {
            usage: Usage::default(),
            stop_reason,
        }));
    }

    None
}

// --- Wire types for OpenAI API serialization ---

#[derive(Serialize)]
struct WireRequest {
    model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<WireToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<String>,
}

#[derive(Serialize)]
struct WireTool {
    r#type: String,
    function: WireFunction,
}

#[derive(Serialize)]
struct WireFunction {
    name: String,
    description: String,
    parameters: Value,
}

#[derive(Serialize, Deserialize)]
struct WireToolCall {
    id: String,
    r#type: String,
    function: WireToolCallFunction,
}

#[derive(Serialize, Deserialize)]
struct WireToolCallFunction {
    name: String,
    arguments: String,
}

#[derive(Deserialize)]
struct WireResponse {
    choices: Vec<WireChoice>,
    usage: WireUsage,
}

#[derive(Deserialize)]
struct WireChoice {
    message: WireChoiceMessage,
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct WireChoiceMessage {
    content: Option<String>,
    tool_calls: Option<Vec<WireToolCall>>,
}

#[derive(Deserialize)]
struct WireUsage {
    prompt_tokens: u32,
    completion_tokens: u32,
}
