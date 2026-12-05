//! Google AI Studio: chat through Gemini's OpenAI-compatible endpoint, models through the native one.

use async_trait::async_trait;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::openai_compat::OpenAiCompat;
use super::registry::{GOOGLE_DEFAULT_BASE_URL, ProviderKind, ProviderKindDescriptor, descriptor};
use super::types::*;
use super::{LlmProvider, ProviderSettings};
use crate::config::Secret;

pub struct GoogleAiStudio {
    client: OpenAiCompat,
    api_key: Secret,
}

/// `…/v1beta/openai/` → `…/v1beta/models`.
pub fn models_url(base_url: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    format!("{}/models", trimmed.strip_suffix("/openai").unwrap_or(trimmed))
}

impl GoogleAiStudio {
    pub fn new(http: reqwest::Client, settings: &ProviderSettings) -> Self {
        let base = settings.config_or("base_url", GOOGLE_DEFAULT_BASE_URL);
        let api_key = settings.secret("api_key");
        Self { client: OpenAiCompat::new(http, &base, api_key.clone()), api_key }
    }
}

#[async_trait]
impl LlmProvider for GoogleAiStudio {
    fn descriptor(&self) -> &'static ProviderKindDescriptor {
        descriptor(ProviderKind::GoogleAiStudio)
    }

    async fn list_models(&self) -> Result<Vec<DiscoveredModel>, ProviderError> {
        let url = models_url(self.client.base_url());
        let mut models = Vec::new();
        let mut page = String::new();
        // Bounded: the list is a few dozen entries.
        for _ in 0..20 {
            let page_url = if page.is_empty() {
                format!("{url}?pageSize=200")
            } else {
                format!("{url}?pageSize=200&pageToken={page}")
            };
            let body = self.client.get_json(&page_url, Some(("x-goog-api-key", self.api_key.expose()))).await?;
            for m in body.get("models").and_then(Value::as_array).into_iter().flatten() {
                let generates = m
                    .get("supportedGenerationMethods")
                    .and_then(Value::as_array)
                    .is_some_and(|a| a.iter().any(|v| v == "generateContent"));
                let Some(name) = m.get("name").and_then(Value::as_str).filter(|_| generates) else { continue };
                let id = name.strip_prefix("models/").unwrap_or(name).to_string();
                models.push(DiscoveredModel {
                    display_name: m.get("displayName").and_then(Value::as_str).unwrap_or(&id).to_string(),
                    context_window: m
                        .get("inputTokenLimit")
                        .and_then(Value::as_u64)
                        .and_then(|n| u32::try_from(n).ok()),
                    model_id: id,
                });
            }
            match body.get("nextPageToken").and_then(Value::as_str) {
                Some(token) => page = token.to_string(),
                None => break,
            }
        }
        Ok(models)
    }

    async fn chat(&self, call: ChatCall, cancel: CancellationToken) -> Result<ChatStream, ProviderError> {
        self.client.chat(&call, cancel).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_model_list_is_derived_from_the_compat_base() {
        assert_eq!(models_url(GOOGLE_DEFAULT_BASE_URL), "https://generativelanguage.googleapis.com/v1beta/models");
    }
}
