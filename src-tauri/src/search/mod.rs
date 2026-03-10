pub mod langsearch;
pub mod openrouter;
mod registry;
pub mod serper;
pub mod store;

pub use registry::SearchRegistry;

use std::future::Future;
use std::pin::Pin;

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchResult {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchQuery {
    pub text: String,
    /// Maximum number of results to return.
    pub max_results: Option<usize>,
}

#[derive(Debug, thiserror::Error)]
pub enum SearchError {
    #[error("search request failed: {0}")]
    Request(String),
    #[error("search provider not configured: {0}")]
    NotConfigured(String),
    #[error("search provider unavailable: {0}")]
    Unavailable(String),
}

// ---------------------------------------------------------------------------
// Provider trait
// ---------------------------------------------------------------------------

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A search provider that can return web search results.
///
/// Implemented by:
/// - Dedicated providers (Brave, DuckDuckGo) that live in `src/search/`
/// - Virtual providers surfaced by model provider instances (OpenRouter, Claude Code)
///   via `ProviderModule::search_provider()`
pub trait SearchProvider: Send + Sync {
    /// Human-readable name shown in the search provider picker.
    fn display_name(&self) -> &str;

    /// Unique key for this provider instance. For virtual providers derived
    /// from a model provider, this is typically `"{provider_type}:{instance_id}"`.
    fn provider_key(&self) -> String;

    /// Whether this provider requires an API key or external configuration
    /// to function. Providers like DuckDuckGo return `false`.
    fn requires_config(&self) -> bool { true }

    /// Execute a search query and return results.
    fn search(&self, query: SearchQuery) -> BoxFuture<'_, Result<Vec<SearchResult>, SearchError>>;
}
