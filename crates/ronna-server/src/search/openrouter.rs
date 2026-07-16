use std::sync::Arc;

use reqwest::Client;
use reqwest::header::{HeaderMap, HeaderValue};
use serde::Deserialize;

use super::{BoxFuture, SearchError, SearchProvider, SearchQuery, SearchResult};

const ENDPOINT: &str = "https://openrouter.ai/api/v1/chat/completions";

/// Search via OpenRouter's `:online` web search plugin.
///
/// Makes a non-streaming chat completion with a cheap model, appending
/// `:online` to the model slug. Citations come back as `url_citation`
/// annotations on the assistant message.
pub struct OpenRouterSearchProvider {
    display_name: String,
    provider_key: String,
    api_key: String,
    model: String,
    client: Client,
}

impl OpenRouterSearchProvider {
    pub fn new(provider_id: &str, api_key: String, model: Option<String>) -> Arc<Self> {
        let model = model.unwrap_or_else(|| "google/gemini-2.0-flash-001".into());
        Arc::new(Self {
            display_name: format!("OpenRouter ({model})"),
            provider_key: format!("openrouter:{provider_id}"),
            api_key,
            model,
            client: crate::http::client(),
        })
    }
}

// --- Wire types for the OR response ---

#[derive(Deserialize)]
struct ChatResponse {
    #[serde(default)]
    choices: Vec<Choice>,
}

#[derive(Deserialize)]
struct Choice {
    #[serde(default)]
    message: ChoiceMessage,
}

#[derive(Deserialize, Default)]
struct ChoiceMessage {
    #[serde(default)]
    #[allow(dead_code)]
    content: Option<String>,
    #[serde(default)]
    annotations: Vec<Annotation>,
}

#[derive(Deserialize)]
struct Annotation {
    #[serde(default)]
    url_citation: Option<UrlCitation>,
}

#[derive(Deserialize)]
struct UrlCitation {
    #[serde(default)]
    url: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    content: String,
}

// --- Trait impl ---

impl SearchProvider for OpenRouterSearchProvider {
    fn display_name(&self) -> &str {
        &self.display_name
    }

    fn provider_key(&self) -> String {
        self.provider_key.clone()
    }

    fn requires_config(&self) -> bool {
        false // virtual provider — config comes from model provider
    }

    fn search(&self, query: SearchQuery) -> BoxFuture<'_, Result<Vec<SearchResult>, SearchError>> {
        Box::pin(async move {
            let max = query.max_results.unwrap_or(10);

            let model_online = format!("{}:online", self.model);

            let body = serde_json::json!({
                "model": model_online,
                "messages": [
                    {
                        "role": "user",
                        "content": format!(
                            "Search the web for: {}\n\n\
                             Return up to {max} results. \
                             For each result, cite the source URL.",
                            query.text
                        ),
                    }
                ],
                "plugins": [{
                    "id": "web",
                    "max_results": max,
                }],
            });

            let mut headers = HeaderMap::new();
            headers.insert(
                "HTTP-Referer",
                HeaderValue::from_static("https://ronna.dev"),
            );
            headers.insert("X-Title", HeaderValue::from_static("Ronna Lightspeed"));

            let resp = self
                .client
                .post(ENDPOINT)
                .bearer_auth(&self.api_key)
                .headers(headers)
                .json(&body)
                .send()
                .await
                .map_err(|e| SearchError::Request(e.to_string()))?;

            if !resp.status().is_success() {
                let status = resp.status();
                let text = resp.text().await.unwrap_or_default();
                return Err(SearchError::Request(format!("{status}: {text}")));
            }

            let data: ChatResponse = resp
                .json()
                .await
                .map_err(|e| SearchError::Request(format!("failed to parse response: {e}")))?;

            let message = data
                .choices
                .into_iter()
                .next()
                .map(|c| c.message)
                .unwrap_or_default();

            // Extract search results from annotations
            let mut results: Vec<SearchResult> = message
                .annotations
                .into_iter()
                .filter_map(|a| {
                    let cite = a.url_citation?;
                    if cite.url.is_empty() {
                        return None;
                    }
                    Some(SearchResult {
                        title: if cite.title.is_empty() {
                            cite.url.clone()
                        } else {
                            cite.title
                        },
                        url: cite.url,
                        snippet: cite.content,
                    })
                })
                .collect();

            // Deduplicate by URL (OR may cite the same source multiple times)
            let mut seen = std::collections::HashSet::new();
            results.retain(|r| seen.insert(r.url.clone()));

            Ok(results)
        })
    }
}
