//! Hugging Face: dedicated Inference Endpoints or the Inference Providers router.

use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::openai_compat::OpenAiCompat;
use super::registry::{HF_DEFAULT_BASE_URL, ProviderKind, ProviderKindDescriptor, descriptor};
use super::types::*;
use super::{LlmProvider, ProviderSettings};

const HUB_URL: &str = "https://huggingface.co";
/// An endpoint scaled to zero answers 503 while it starts: wait 10 s, 20 s, … 50 s.
const WAKE_UP_STEP: Duration = Duration::from_secs(10);

pub struct HuggingFace {
    client: OpenAiCompat,
    /// `None` when the endpoint is not Hugging Face's: its token is none of the Hub's business.
    credits_url: Option<String>,
}

/// The Hub's balance endpoint for the account (or organisation) that pays for `base_url`.
fn credits_url(base_url: &str, organization: Option<&str>) -> Option<String> {
    let host = reqwest::Url::parse(base_url).ok()?.host_str()?.to_ascii_lowercase();
    let hosted = [".huggingface.co", ".huggingface.cloud"].iter().any(|suffix| host.ends_with(suffix));
    hosted.then(|| match organization {
        Some(name) => format!("{HUB_URL}/api/organizations/{name}/billing/credits"),
        None => format!("{HUB_URL}/api/settings/billing/credits"),
    })
}

fn parse_credits(body: &Value) -> Option<QuotaSnapshot> {
    Some(QuotaSnapshot {
        credits_remaining: Some(body.get("balanceUsd")?.as_f64()?),
        billing_mode: body.get("billingMode").and_then(Value::as_str).map(str::to_string),
        ..Default::default()
    })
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
        let organization = settings.config.get("billing_organization").map(String::as_str);
        Self {
            credits_url: credits_url(&base, organization),
            client: OpenAiCompat::new(http, &api_base(&base), settings.secret("token")).waking_up(WAKE_UP_STEP),
        }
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

    async fn quota(&self) -> Result<Option<QuotaSnapshot>, ProviderError> {
        let Some(url) = &self.credits_url else { return Ok(None) };
        let body = self.client.get_json(url, None).await.map_err(|e| match e.kind {
            ProviderErrorKind::Forbidden => ProviderError::new(
                e.kind,
                "this access token may not read billing (403): use a token with billing read permission",
            ),
            _ => e,
        })?;
        parse_credits(&body).map(Some).ok_or_else(|| ProviderError::protocol("the Hub reported no balance"))
    }

    async fn chat(&self, call: ChatCall, cancel: CancellationToken) -> Result<ChatStream, ProviderError> {
        if call.generate_image {
            return self.client.generate_image(&call, cancel).await;
        }
        self.client.chat(&call, cancel).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn credits_are_asked_only_for_hugging_face_endpoints() {
        let own = Some("https://huggingface.co/api/settings/billing/credits".to_string());
        assert_eq!(credits_url("https://x.endpoints.huggingface.cloud", None), own);
        assert_eq!(credits_url("https://router.huggingface.co/v1", None), own);
        assert_eq!(
            credits_url("https://router.huggingface.co/v1", Some("acme")).unwrap(),
            "https://huggingface.co/api/organizations/acme/billing/credits"
        );
        for other in ["http://127.0.0.1:8499/v1", "https://huggingface.co.evil.example/v1", "nonsense"] {
            assert_eq!(credits_url(other, None), None, "{other}");
        }
    }

    #[test]
    fn only_spent_prepaid_credits_are_exhausted() {
        let now = chrono::Utc::now();
        let balance = |usd: f64, mode: &str| parse_credits(&json!({"balanceUsd": usd, "billingMode": mode})).unwrap();
        assert!(balance(0.0, "prepaid").exhausted(now));
        assert!(!balance(0.5, "prepaid").exhausted(now));
        assert!(!balance(0.0, "postpaid").exhausted(now));
        assert!(parse_credits(&json!({})).is_none());
    }

    #[test]
    fn bare_hosts_get_v1() {
        assert_eq!(api_base("https://x.endpoints.huggingface.cloud/"), "https://x.endpoints.huggingface.cloud/v1");
        assert_eq!(api_base("https://router.huggingface.co/v1"), "https://router.huggingface.co/v1");
        assert_eq!(api_base("http://127.0.0.1:9000"), "http://127.0.0.1:9000/v1");
    }
}
