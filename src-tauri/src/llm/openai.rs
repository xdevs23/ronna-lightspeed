use std::future::Future;
use std::pin::Pin;

use eventsource_stream::Eventsource;
use futures::stream::{self, StreamExt};
use reqwest::Client;
use reqwest::header::{HeaderMap, HeaderValue};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::{debug, info, warn};

use crate::store::StoreError;

use super::LlmProvider;
use super::provider_module::{mask_secret, ProviderModule, StreamContext, StreamOutput};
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

impl OpenAiProvider {
    fn is_openrouter(&self) -> bool {
        self.base_url.contains("openrouter.ai")
    }

    fn resolve_vendor(&self, model_id: &str) -> String {
        if self.is_openrouter() {
            model_id
                .split('/')
                .next()
                .map(|prefix| {
                    let mut chars = prefix.chars();
                    match chars.next() {
                        Some(c) => c.to_uppercase().to_string() + chars.as_str(),
                        None => prefix.to_string(),
                    }
                })
                .unwrap_or_else(|| "Unknown".to_string())
        } else if self.base_url == DEFAULT_BASE_URL {
            "OpenAI".to_string()
        } else {
            "OpenAI (custom)".to_string()
        }
    }
}

impl LlmProvider for OpenAiProvider {
    async fn list_models(&self) -> Result<Vec<ModelInfo>, LlmError> {
        let url = format!("{}/models", self.base_url);
        info!(url, "fetching model list");

        let response = self
            .client
            .get(&url)
            .bearer_auth(&self.api_key)
            .headers(self.extra_headers.clone())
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
        let mut models: Vec<ModelInfo> = wire
            .data
            .into_iter()
            .map(|m| {
                let vendor = self.resolve_vendor(&m.id);
                ModelInfo {
                    name: m.name.unwrap_or_else(|| m.id.clone()),
                    id: m.id,
                    vendor,
                }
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
            "openai complete request"
        );
        debug!(body = ?serde_json::to_string(&request.messages), "request messages");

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
            warn!(status, body = %text, "openai complete failed");
            return Err(LlmError::Api {
                status,
                message: text,
            });
        }

        let wire: WireResponse = response.json().await?;
        let parsed = self.parse_response(wire)?;
        info!(
            input_tokens = parsed.usage.input_tokens,
            output_tokens = parsed.usage.output_tokens,
            stop_reason = ?parsed.stop_reason,
            "openai complete response"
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
            "openai stream request"
        );
        debug!(body = ?serde_json::to_string(&request.messages), "request messages");

        let body = self.build_request_body(&request, true);
        let client = self.client.clone();
        let api_key = self.api_key.clone();
        let endpoint = self.endpoint();
        let headers = self.extra_headers.clone();

        type Inner = EventStream; // Pin<Box<dyn Stream<Item = Result<StreamEvent, LlmError>> + Send>>

        enum Phase {
            Init(Client, String, String, HeaderMap, WireRequest),
            Streaming(Inner),
        }

        let lazy = stream::unfold(
            Phase::Init(client, api_key, endpoint, headers, body),
            |phase| async move {
                match phase {
                    Phase::Init(client, api_key, endpoint, headers, body) => {
                        let result = client
                            .post(&endpoint)
                            .bearer_auth(&api_key)
                            .headers(headers)
                            .json(&body)
                            .send()
                            .await;

                        let response = match result {
                            Ok(r) => r,
                            Err(e) => {
                                warn!(error = %e, "openai stream failed");
                                let empty = Box::pin(stream::empty()) as Inner;
                                return Some((Err(LlmError::Http(e)), Phase::Streaming(empty)));
                            }
                        };

                        if !response.status().is_success() {
                            let status = response.status().as_u16();
                            let text = response.text().await.unwrap_or_default();
                            warn!(status, body = %text, "openai stream failed");
                            let empty: Inner = Box::pin(stream::empty());
                            return Some((
                                Err(LlmError::Api { status, message: text }),
                                Phase::Streaming(empty),
                            ));
                        }

                        info!("openai stream connected");
                        let sse = response.bytes_stream().eventsource().filter_map(
                            |result| async move {
                                match result {
                                    Ok(event) if event.data == SSE_DONE => None,
                                    Ok(event) => parse_sse_chunk(&event.data),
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

#[derive(Deserialize)]
struct WireModelsResponse {
    data: Vec<WireModel>,
}

#[derive(Deserialize)]
struct WireModel {
    id: String,
    name: Option<String>,
}

// --- ProviderModule implementations ---

use rusqlite::OptionalExtension;

fn http_provider_save(
    conn: &Connection,
    table: &str,
    provider_id: &str,
    config: &Value,
) -> Result<(), StoreError> {
    let api_key = config["api_key"].as_str().unwrap_or("");
    let base_url = config["base_url"].as_str();
    conn.execute(
        &format!(
            "INSERT INTO {table} (provider_id, api_key, base_url)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(provider_id) DO UPDATE SET
                 api_key = excluded.api_key,
                 base_url = excluded.base_url"
        ),
        (provider_id, api_key, base_url),
    )?;
    Ok(())
}

fn http_provider_get(
    conn: &Connection,
    table: &str,
    provider_id: &str,
) -> Result<Value, StoreError> {
    let result = conn
        .prepare(&format!(
            "SELECT api_key, base_url FROM {table} WHERE provider_id = ?1"
        ))?
        .query_row([provider_id], |row| {
            Ok(serde_json::json!({
                "api_key": row.get::<_, String>(0)?,
                "base_url": row.get::<_, Option<String>>(1)?,
            }))
        })
        .optional()?;
    Ok(result.unwrap_or(Value::Null))
}

fn http_provider_delete(
    conn: &Connection,
    table: &str,
    provider_id: &str,
) -> Result<(), StoreError> {
    conn.execute(
        &format!("DELETE FROM {table} WHERE provider_id = ?1"),
        [provider_id],
    )?;
    Ok(())
}

fn http_provider_summary(
    conn: &Connection,
    table: &str,
    provider_id: &str,
) -> Result<Option<String>, StoreError> {
    let config = http_provider_get(conn, table, provider_id)?;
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

// --- OpenAI ---

pub struct OpenAiModule;

impl ProviderModule for OpenAiModule {
    fn type_id(&self) -> &'static str {
        "openai"
    }

    fn display_name(&self) -> &'static str {
        "OpenAI"
    }

    fn description(&self) -> &'static str {
        "GPT, o-series, or any compatible API"
    }

    fn initialize_storage(&self, conn: &Connection) -> Result<(), StoreError> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS provider_openai (
                provider_id TEXT PRIMARY KEY REFERENCES provider_instances(id) ON DELETE CASCADE,
                api_key     TEXT NOT NULL,
                base_url    TEXT
            )",
        )?;
        Ok(())
    }

    fn get_config(&self, conn: &Connection, provider_id: &str) -> Result<Value, StoreError> {
        http_provider_get(conn, "provider_openai", provider_id)
    }

    fn save_config(
        &self,
        conn: &Connection,
        provider_id: &str,
        config: Value,
    ) -> Result<(), StoreError> {
        http_provider_save(conn, "provider_openai", provider_id, &config)
    }

    fn delete_config(&self, conn: &Connection, provider_id: &str) -> Result<(), StoreError> {
        http_provider_delete(conn, "provider_openai", provider_id)
    }

    fn summary(&self, conn: &Connection, provider_id: &str) -> Result<Option<String>, StoreError> {
        http_provider_summary(conn, "provider_openai", provider_id)
    }

    fn stream(
        &self,
        ctx: StreamContext,
    ) -> Pin<Box<dyn Future<Output = Result<StreamOutput, LlmError>> + Send + '_>> {
        Box::pin(async move {
            let api_key = ctx.config["api_key"]
                .as_str()
                .ok_or_else(|| LlmError::MissingKey("openai".into()))?
                .to_string();
            let base_url = ctx.config["base_url"].as_str().map(String::from);

            let provider = OpenAiProvider::new(api_key, base_url);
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
                .ok_or_else(|| LlmError::MissingKey("openai".into()))?
                .to_string();
            let base_url = config["base_url"].as_str().map(String::from);

            let provider = OpenAiProvider::new(api_key, base_url);
            provider.list_models().await
        })
    }
}

// --- OpenRouter ---

pub struct OpenRouterModule;

impl ProviderModule for OpenRouterModule {
    fn type_id(&self) -> &'static str {
        "openrouter"
    }

    fn display_name(&self) -> &'static str {
        "OpenRouter"
    }

    fn description(&self) -> &'static str {
        "Unified access to hundreds of models"
    }

    fn initialize_storage(&self, conn: &Connection) -> Result<(), StoreError> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS provider_openrouter (
                provider_id TEXT PRIMARY KEY REFERENCES provider_instances(id) ON DELETE CASCADE,
                api_key     TEXT NOT NULL,
                base_url    TEXT
            )",
        )?;
        Ok(())
    }

    fn get_config(&self, conn: &Connection, provider_id: &str) -> Result<Value, StoreError> {
        http_provider_get(conn, "provider_openrouter", provider_id)
    }

    fn save_config(
        &self,
        conn: &Connection,
        provider_id: &str,
        config: Value,
    ) -> Result<(), StoreError> {
        http_provider_save(conn, "provider_openrouter", provider_id, &config)
    }

    fn delete_config(&self, conn: &Connection, provider_id: &str) -> Result<(), StoreError> {
        http_provider_delete(conn, "provider_openrouter", provider_id)
    }

    fn summary(&self, conn: &Connection, provider_id: &str) -> Result<Option<String>, StoreError> {
        http_provider_summary(conn, "provider_openrouter", provider_id)
    }

    fn stream(
        &self,
        ctx: StreamContext,
    ) -> Pin<Box<dyn Future<Output = Result<StreamOutput, LlmError>> + Send + '_>> {
        Box::pin(async move {
            let api_key = ctx.config["api_key"]
                .as_str()
                .ok_or_else(|| LlmError::MissingKey("openrouter".into()))?
                .to_string();
            let base_url = ctx.config["base_url"].as_str().map(String::from);

            let provider = OpenAiProvider::openrouter(api_key, base_url);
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
                .ok_or_else(|| LlmError::MissingKey("openrouter".into()))?
                .to_string();
            let base_url = config["base_url"].as_str().map(String::from);

            let provider = OpenAiProvider::openrouter(api_key, base_url);
            provider.list_models().await
        })
    }
}
