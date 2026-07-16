pub mod anthropic;
pub mod claude_code;
pub mod config;
pub mod http_store;
pub mod kimi;
pub mod kimi_oauth;
pub mod kimi_store;
pub mod mistral;
pub mod openai;
pub mod openai_responses;
pub mod provider_module;
pub mod providers;
pub mod registry;
pub mod render;
pub mod types;

use types::{CompletionRequest, EventStream, LlmError, ModelInfo};

pub use provider_module::{ProviderModule, StreamContext, StreamOutput};
pub use registry::ProviderRegistry;
pub use types::{ModelSelector, ProviderRequest, ProviderResponse, ProviderRx, ProviderTx};

/// Internal trait for HTTP-based providers (Anthropic, OpenAI).
/// Used by the provider module implementations but not exposed to the app.
pub(crate) trait LlmProvider: Send + Sync {
    fn stream(
        &self,
        request: CompletionRequest,
    ) -> impl Future<Output = Result<EventStream, LlmError>> + Send;

    fn list_models(&self) -> impl Future<Output = Result<Vec<ModelInfo>, LlmError>> + Send {
        async { Ok(vec![]) }
    }
}

/// Build the provider registry with all available provider modules.
/// This is the only place that imports concrete provider types —
/// callers (lib.rs) use only the ProviderRegistry abstraction.
pub async fn build_registry(
    mcp: std::sync::Arc<crate::runtime::mcp::McpServer>,
    tx: crate::store::StoreTx,
    bus: std::sync::Arc<crate::turns::EventBus>,
) -> ProviderRegistry {
    let mut registry = ProviderRegistry::new();
    registry.register(Box::new(anthropic::AnthropicModule::new(tx.clone()).await));
    registry.register(Box::new(openai_responses::OpenAiModule::new(tx.clone()).await));
    registry.register(Box::new(openai::OpenRouterModule::new(tx.clone()).await));
    registry.register(Box::new(mistral::MistralModule::new(tx.clone()).await));
    registry.register(Box::new(kimi::KimiModule::new(tx.clone(), bus).await));
    registry.register(Box::new(claude_code::ClaudeCodeModule::new(mcp, tx).await));
    registry
}
