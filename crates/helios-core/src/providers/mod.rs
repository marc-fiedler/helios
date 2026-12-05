//! LLM providers behind one trait (docs/PROVIDERS.md).
//!
//! The orchestrator only ever sees [`LlmProvider`], [`ChatCall`] and the [`ChatEvent`] stream, so
//! adding a provider kind never touches it.

pub mod admin;
pub mod claude_code;
pub mod cli;
#[cfg(test)]
mod cli_tests;
pub mod codex;
pub mod factory;
pub mod google_ai_studio;
pub mod huggingface;
pub mod metered;
pub mod openai_compat;
pub mod registry;
pub mod schema;
pub mod types;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

pub use factory::{DefaultFactory, ProviderFactory, ProviderSettings};
pub use registry::{ProviderKind, ProviderKindDescriptor, descriptor, descriptors};
pub use types::*;

#[async_trait]
pub trait LlmProvider: Send + Sync {
    fn descriptor(&self) -> &'static ProviderKindDescriptor;

    /// Models the provider offers (kinds without model listing return the suggested names).
    async fn list_models(&self) -> Result<Vec<DiscoveredModel>, ProviderError>;

    /// Start one call. Dropping the stream or firing `cancel` aborts it.
    async fn chat(&self, call: ChatCall, cancel: CancellationToken) -> Result<ChatStream, ProviderError>;

    /// Current quota, when the kind can query it outside a chat call.
    async fn quota(&self) -> Result<Option<QuotaSnapshot>, ProviderError> {
        Ok(None)
    }

    /// Credentials and reachability check.
    async fn test(&self) -> Result<TestReport, ProviderError> {
        let started = std::time::Instant::now();
        let models = self.list_models().await?;
        Ok(TestReport {
            latency_ms: started.elapsed().as_millis() as u64,
            detail: format!("{} models listed", models.len()),
            cli_version: None,
        })
    }
}
