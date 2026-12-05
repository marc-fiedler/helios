//! Hugging Face: dedicated Inference Endpoints or the Inference Providers router.

use async_trait::async_trait;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::openai_compat::OpenAiCompat;
use super::registry::{HF_DEFAULT_BASE_URL, ProviderKind, ProviderKindDescriptor, descriptor};
use super::types::*;
use super::{LlmProvider, ProviderSettings};

pub struct HuggingFace {
    client: OpenAiCompat,
}

/// A bare endpoint host gets `/v1`; a URL that already has a path is used as given.
pub fn api_base(base_url: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    let path = trimmed.split_once("://").map(|(_, rest)| rest).unwrap_or(trimmed);
    if path.contains('/') { trimmed.to_string() } else { format!("{trimmed}/v1") }
}

impl HuggingFace {
    pub fn new(http: reqwest::Client, settings: &ProviderSettings) -> Self {
        let base = settings.config_or("base_url", HF_DEFAULT_BASE_URL);
        Self { client: OpenAiCompat::new(http, &api_base(&base), settings.secret("token")) }
    }
}

#[async_trait]
impl LlmProvider for HuggingFace {
    fn descriptor(&self) -> &'static ProviderKindDescriptor {
        descriptor(ProviderKind::Huggingface)
    }

    async fn list_models(&self) -> Result<Vec<DiscoveredModel>, ProviderError> {
        let body = self.client.get_json(&format!("{}/models", self.client.base_url()), None).await?;
        let data = body
            .get("data")
            .and_then(Value::as_array)
            .ok_or_else(|| ProviderError::protocol("the model list has no `data` array"))?;
        Ok(data
            .iter()
            .filter_map(|m| {
                let id = m.get("id")?.as_str()?.to_string();
                let context_window = m
                    .get("context_length")
                    .or_else(|| m.pointer("/providers/0/context_length"))
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok());
                Some(DiscoveredModel { display_name: id.clone(), model_id: id, context_window })
            })
            .collect())
    }

    async fn chat(&self, call: ChatCall, cancel: CancellationToken) -> Result<ChatStream, ProviderError> {
        self.client.chat(&call, cancel).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_hosts_get_v1() {
        assert_eq!(api_base("https://x.endpoints.huggingface.cloud/"), "https://x.endpoints.huggingface.cloud/v1");
        assert_eq!(api_base("https://router.huggingface.co/v1"), "https://router.huggingface.co/v1");
        assert_eq!(api_base("http://127.0.0.1:9000"), "http://127.0.0.1:9000/v1");
    }
}
