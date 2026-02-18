pub mod anthropic;
pub mod claude_code;
pub mod config;
pub mod openai;
pub mod provider_module;
pub mod providers;
pub mod registry;
pub mod types;

use types::{CompletionRequest, CompletionResponse, EventStream, LlmError, ModelInfo};

pub use provider_module::{ProviderModule, StreamContext, StreamOutput};
pub use registry::ProviderRegistry;

/// Internal trait for HTTP-based providers (Anthropic, OpenAI).
/// Used by the provider module implementations but not exposed to the app.
pub(crate) trait LlmProvider: Send + Sync {
    fn complete(
        &self,
        request: CompletionRequest,
    ) -> impl Future<Output = Result<CompletionResponse, LlmError>> + Send;

    fn stream(
        &self,
        request: CompletionRequest,
    ) -> impl Future<Output = Result<EventStream, LlmError>> + Send;

    fn list_models(&self) -> impl Future<Output = Result<Vec<ModelInfo>, LlmError>> + Send {
        async { Ok(vec![]) }
    }
}
