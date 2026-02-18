use std::future::Future;
use std::pin::Pin;

use eventsource_stream::Eventsource;
use futures::stream::{self, StreamExt};
use reqwest::Client;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::{debug, info, warn};

use crate::store::StoreError;

use super::LlmProvider;
use super::provider_module::{mask_secret, ProviderModule, StreamContext, StreamOutput};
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
    async fn list_models(&self) -> Result<Vec<ModelInfo>, LlmError> {
        let url = format!("{}/v1/models", self.base_url);
        info!(url, "fetching model list");

        let response = self
            .client
            .get(&url)
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", API_VERSION)
            .send()
            .await?;

        if !response.status().is_success() {
            let status = response.status().as_u16();
            let text = response.text().await.unwrap_or_default();
            warn!(status, body = %text, "list_models failed");
            return Err(LlmError::Api {
                status,
                message: text,
            });
        }

        let wire: WireModelsResponse = response.json().await?;
        let vendor = if self.base_url == DEFAULT_BASE_URL {
            "Anthropic"
        } else {
            "Anthropic (custom)"
        };

        let mut models: Vec<ModelInfo> = wire
            .data
            .into_iter()
            .map(|m| ModelInfo {
                name: m.display_name.unwrap_or_else(|| m.id.clone()),
                id: m.id,
                vendor: vendor.to_string(),
            })
            .collect();
        models.sort_by(|a, b| a.name.cmp(&b.name));
        info!(count = models.len(), "fetched models");
        Ok(models)
    }

    async fn complete(&self, request: CompletionRequest) -> Result<CompletionResponse, LlmError> {
        let msg_count = request.messages.len();
        let tool_count = request.tools.len();
        info!(
            model = %request.model,
            messages = msg_count,
            tools = tool_count,
            "anthropic complete request"
        );
        debug!(body = ?serde_json::to_string(&request.messages), "request messages");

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
            warn!(status, body = %text, "anthropic complete failed");
            return Err(LlmError::Api {
                status,
                message: text,
            });
        }

        let wire: WireResponse = response.json().await?;
        let parsed = self.parse_response(wire);
        info!(
            input_tokens = parsed.usage.input_tokens,
            output_tokens = parsed.usage.output_tokens,
            stop_reason = ?parsed.stop_reason,
            "anthropic complete response"
        );
        Ok(parsed)
    }

    async fn stream(
        &self,
        request: CompletionRequest,
    ) -> Result<EventStream, LlmError> {
        let msg_count = request.messages.len();
        info!(
            model = %request.model,
            messages = msg_count,
            "anthropic stream request"
        );
        debug!(body = ?serde_json::to_string(&request.messages), "request messages");

        let body = self.build_request_body(&request, true);
        let client = self.client.clone();
        let api_key = self.api_key.clone();
        let url = format!("{}/v1/messages", self.base_url);

        type Inner = EventStream;

        enum Phase {
            Init(Client, String, String, WireRequest),
            Streaming(Inner),
        }

        let lazy = stream::unfold(
            Phase::Init(client, api_key, url, body),
            |phase| async move {
                match phase {
                    Phase::Init(client, api_key, url, body) => {
                        let result = client
                            .post(&url)
                            .header("x-api-key", &api_key)
                            .header("anthropic-version", API_VERSION)
                            .json(&body)
                            .send()
                            .await;

                        let response = match result {
                            Ok(r) => r,
                            Err(e) => {
                                warn!(error = %e, "anthropic stream failed");
                                let empty = Box::pin(stream::empty()) as Inner;
                                return Some((Err(LlmError::Http(e)), Phase::Streaming(empty)));
                            }
                        };

                        if !response.status().is_success() {
                            let status = response.status().as_u16();
                            let text = response.text().await.unwrap_or_default();
                            warn!(status, body = %text, "anthropic stream failed");
                            let empty = Box::pin(stream::empty()) as Inner;
                            return Some((
                                Err(LlmError::Api { status, message: text }),
                                Phase::Streaming(empty),
                            ));
                        }

                        info!("anthropic stream connected");
                        let sse = response.bytes_stream().eventsource().filter_map(
                            |result| async move {
                                match result {
                                    Ok(event) => parse_sse_event(&event.data),
                                    Err(e) => {
                                        warn!("SSE stream error: {e}");
                                        Some(Err(LlmError::Stream(e.to_string())))
                                    }
                                }
                            },
                        );

                        Some((Ok(StreamEvent::Connected), Phase::Streaming(Box::pin(sse))))
                    }
                    Phase::Streaming(mut inner) => {
                        inner.next().await.map(|event| (event, Phase::Streaming(inner)))
                    }
                }
            },
        );

        Ok(Box::pin(lazy))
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

#[derive(Deserialize)]
struct WireModelsResponse {
    data: Vec<WireModel>,
}

#[derive(Deserialize)]
struct WireModel {
    id: String,
    display_name: Option<String>,
}

// --- ProviderModule implementation ---

pub struct AnthropicModule;

impl ProviderModule for AnthropicModule {
    fn type_id(&self) -> &'static str {
        "anthropic"
    }

    fn display_name(&self) -> &'static str {
        "Anthropic"
    }

    fn description(&self) -> &'static str {
        "Claude models via Messages API"
    }

    fn initialize_storage(&self, conn: &Connection) -> Result<(), StoreError> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS provider_anthropic (
                provider_id TEXT PRIMARY KEY REFERENCES provider_instances(id) ON DELETE CASCADE,
                api_key     TEXT NOT NULL,
                base_url    TEXT
            )",
        )?;
        Ok(())
    }

    fn get_config(&self, conn: &Connection, provider_id: &str) -> Result<Value, StoreError> {
        let result = conn
            .prepare("SELECT api_key, base_url FROM provider_anthropic WHERE provider_id = ?1")?
            .query_row([provider_id], |row| {
                Ok(serde_json::json!({
                    "api_key": row.get::<_, String>(0)?,
                    "base_url": row.get::<_, Option<String>>(1)?,
                }))
            })
            .optional()?;
        Ok(result.unwrap_or(Value::Null))
    }

    fn save_config(
        &self,
        conn: &Connection,
        provider_id: &str,
        config: Value,
    ) -> Result<(), StoreError> {
        let api_key = config["api_key"].as_str().unwrap_or("");
        let base_url = config["base_url"].as_str();
        conn.execute(
            "INSERT INTO provider_anthropic (provider_id, api_key, base_url)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(provider_id) DO UPDATE SET
                 api_key = excluded.api_key,
                 base_url = excluded.base_url",
            (provider_id, api_key, base_url),
        )?;
        Ok(())
    }

    fn delete_config(&self, conn: &Connection, provider_id: &str) -> Result<(), StoreError> {
        conn.execute(
            "DELETE FROM provider_anthropic WHERE provider_id = ?1",
            [provider_id],
        )?;
        Ok(())
    }

    fn summary(&self, conn: &Connection, provider_id: &str) -> Result<Option<String>, StoreError> {
        let config = self.get_config(conn, provider_id)?;
        if config.is_null() {
            return Ok(None);
        }

        let mut parts = Vec::new();
        if let Some(key) = config["api_key"].as_str().filter(|k| !k.is_empty()) {
            parts.push(mask_secret(key));
        }
        if let Some(url) = config["base_url"].as_str() {
            parts.push(url.to_string());
        }
        Ok(if parts.is_empty() { None } else { Some(parts.join(" · ")) })
    }

    fn stream(
        &self,
        ctx: StreamContext,
    ) -> Pin<Box<dyn Future<Output = Result<StreamOutput, LlmError>> + Send + '_>> {
        Box::pin(async move {
            let api_key = ctx.config["api_key"]
                .as_str()
                .ok_or_else(|| LlmError::MissingKey("anthropic".into()))?
                .to_string();
            let base_url = ctx.config["base_url"].as_str().map(String::from);

            let provider = AnthropicProvider::new(api_key, base_url);
            let request = CompletionRequest {
                model: ctx.model,
                messages: ctx.messages,
                tools: vec![],
                max_tokens: 4096,
                temperature: None,
                stream: true,
            };

            let events = provider.stream(request).await?;
            Ok(StreamOutput {
                events,
                session_id: None,
            })
        })
    }

    fn list_models(
        &self,
        config: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<ModelInfo>, LlmError>> + Send + '_>> {
        Box::pin(async move {
            let api_key = config["api_key"]
                .as_str()
                .ok_or_else(|| LlmError::MissingKey("anthropic".into()))?
                .to_string();
            let base_url = config["base_url"].as_str().map(String::from);

            let provider = AnthropicProvider::new(api_key, base_url);
            provider.list_models().await
        })
    }
}

use rusqlite::OptionalExtension;
