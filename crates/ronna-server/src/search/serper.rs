use std::sync::Arc;

use reqwest::Client;
use serde::Deserialize;

use super::{BoxFuture, SearchError, SearchProvider, SearchQuery, SearchResult};

const ENDPOINT: &str = "https://google.serper.dev/search";

pub struct SerperProvider {
    display_name: String,
    provider_key: String,
    api_key: String,
    client: Client,
}

impl SerperProvider {
    pub fn new(instance_id: &str, api_key: String) -> Arc<Self> {
        Arc::new(Self {
            display_name: "Serper (Google)".into(),
            provider_key: format!("serper:{instance_id}"),
            api_key,
            client: crate::http::client(),
        })
    }
}

// --- API response types ---

#[derive(Deserialize)]
struct SerperResponse {
    #[serde(default)]
    organic: Vec<SerperOrganic>,
}

#[derive(Deserialize)]
struct SerperOrganic {
    #[serde(default)]
    title: String,
    #[serde(default)]
    link: String,
    #[serde(default)]
    snippet: String,
}

// --- Trait impl ---

impl SearchProvider for SerperProvider {
    fn display_name(&self) -> &str {
        &self.display_name
    }

    fn provider_key(&self) -> String {
        self.provider_key.clone()
    }

    fn search(&self, query: SearchQuery) -> BoxFuture<'_, Result<Vec<SearchResult>, SearchError>> {
        Box::pin(async move {
            let num = query.max_results.unwrap_or(10).min(100);

            let body = serde_json::json!({
                "q": query.text,
                "num": num,
            });

            let resp = self
                .client
                .post(ENDPOINT)
                .header("X-API-KEY", &self.api_key)
                .json(&body)
                .send()
                .await
                .map_err(|e| SearchError::Request(e.to_string()))?;

            if !resp.status().is_success() {
                let status = resp.status();
                let text = resp.text().await.unwrap_or_default();
                return Err(SearchError::Request(format!("{status}: {text}")));
            }

            let data: SerperResponse = resp
                .json()
                .await
                .map_err(|e| SearchError::Request(format!("failed to parse response: {e}")))?;

            Ok(data
                .organic
                .into_iter()
                .map(|r| SearchResult {
                    title: r.title,
                    url: r.link,
                    snippet: r.snippet,
                })
                .collect())
        })
    }
}
