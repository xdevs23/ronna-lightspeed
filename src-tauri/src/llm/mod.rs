pub mod anthropic;
pub mod config;
pub mod openai;
pub mod providers;
pub mod types;

use providers::{ModelProvider, ProviderType};
use types::{CompletionRequest, CompletionResponse, EventStream, LlmError, ModelInfo};

pub trait LlmProvider: Send + Sync {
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

    fn trending_models(&self) -> impl Future<Output = Result<Vec<ModelInfo>, LlmError>> + Send {
        async { Ok(vec![]) }
    }
}

pub enum AnyProvider {
    OpenAi(openai::OpenAiProvider),
    Anthropic(anthropic::AnthropicProvider),
}

impl AnyProvider {
    pub fn from_config(provider: &ModelProvider) -> Self {
        match provider.provider_type {
            ProviderType::Openai => Self::OpenAi(openai::OpenAiProvider::new(
                provider.api_key.clone(),
                provider.base_url.clone(),
            )),
            ProviderType::Anthropic => Self::Anthropic(anthropic::AnthropicProvider::new(
                provider.api_key.clone(),
                provider.base_url.clone(),
            )),
            ProviderType::Openrouter => Self::OpenAi(openai::OpenAiProvider::openrouter(
                provider.api_key.clone(),
                provider.base_url.clone(),
            )),
        }
    }

    pub async fn complete(
        &self,
        request: CompletionRequest,
    ) -> Result<CompletionResponse, LlmError> {
        match self {
            Self::OpenAi(p) => p.complete(request).await,
            Self::Anthropic(p) => p.complete(request).await,
        }
    }

    pub async fn stream(
        &self,
        request: CompletionRequest,
    ) -> Result<EventStream, LlmError> {
        match self {
            Self::OpenAi(p) => p.stream(request).await,
            Self::Anthropic(p) => p.stream(request).await,
        }
    }

    pub async fn list_models(&self) -> Result<Vec<ModelInfo>, LlmError> {
        match self {
            Self::OpenAi(p) => p.list_models().await,
            Self::Anthropic(p) => p.list_models().await,
        }
    }
}
