use std::sync::Arc;

use reqwest::Client;
use serde::Deserialize;

use super::{BoxFuture, SearchError, SearchProvider, SearchQuery, SearchResult};

const ENDPOINT: &str = "https://api.langsearch.com/v1/web-search";

pub struct LangSearchProvider {
    display_name: String,
    provider_key: String,
    api_key: String,
    client: Client,
}

impl LangSearchProvider {
    pub fn new(instance_id: &str, api_key: String) -> Arc<Self> {
        Arc::new(Self {
            display_name: "LangSearch".into(),
            provider_key: format!("langsearch:{instance_id}"),
            api_key,
            client: crate::http::client(),
        })
    }
}

// --- API response types ---

#[derive(Deserialize)]
struct LangSearchResponse {
    #[serde(default)]
    code: u16,
    #[serde(default)]
    data: LangSearchData,
}

#[derive(Deserialize, Default)]
struct LangSearchData {
    #[serde(default, rename = "webPages")]
    web_pages: Option<LangSearchWebPages>,
}

#[derive(Deserialize)]
struct LangSearchWebPages {
    #[serde(default)]
    value: Vec<LangSearchPage>,
}

#[derive(Deserialize)]
struct LangSearchPage {
    #[serde(default)]
    name: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    snippet: String,
}

// --- Trait impl ---

impl SearchProvider for LangSearchProvider {
    fn display_name(&self) -> &str {
        &self.display_name
    }

    fn provider_key(&self) -> String {
        self.provider_key.clone()
    }

    fn search(&self, query: SearchQuery) -> BoxFuture<'_, Result<Vec<SearchResult>, SearchError>> {
        Box::pin(async move {
            let count = query.max_results.unwrap_or(10).min(10);

            let body = serde_json::json!({
                "query": query.text,
                "count": count,
                "freshness": "noLimit",
            });

            let resp = self
                .client
                .post(ENDPOINT)
                .bearer_auth(&self.api_key)
                .json(&body)
                .send()
                .await
                .map_err(|e| SearchError::Request(e.to_string()))?;

            if !resp.status().is_success() {
                let status = resp.status();
                let text = resp.text().await.unwrap_or_default();
                return Err(SearchError::Request(format!("{status}: {text}")));
            }

            let data: LangSearchResponse = resp
                .json()
                .await
                .map_err(|e| SearchError::Request(format!("failed to parse response: {e}")))?;

            if data.code != 200 {
                return Err(SearchError::Request(format!(
                    "LangSearch returned code {}",
                    data.code
                )));
            }

            let pages = data
                .data
                .web_pages
                .map(|wp| wp.value)
                .unwrap_or_default();

            Ok(pages
                .into_iter()
                .map(|p| SearchResult {
                    title: p.name,
                    url: p.url,
                    snippet: p.snippet,
                })
                .collect())
        })
    }
}
