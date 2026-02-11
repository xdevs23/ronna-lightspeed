pub mod anthropic;
pub mod config;
pub mod openai;
pub mod providers;
pub mod types;

use types::{CompletionRequest, CompletionResponse, EventStream, LlmError};

pub trait LlmProvider: Send + Sync {
    fn complete(
        &self,
        request: CompletionRequest,
    ) -> impl Future<Output = Result<CompletionResponse, LlmError>> + Send;

    fn stream(
        &self,
        request: CompletionRequest,
    ) -> impl Future<Output = Result<EventStream, LlmError>> + Send;
}

pub enum AnyProvider {
    OpenAi(openai::OpenAiProvider),
    Anthropic(anthropic::AnthropicProvider),
}

impl AnyProvider {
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
}
