//! Operator management of providers and models (docs/PROVIDERS.md §3–5).
//!
//! Credentials are write-only: they enter encrypted and only ever leave as `{set, hint}`.

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::registry::{ProviderKind, ProviderKindDescriptor, descriptor};
use super::{DiscoveredModel, LlmProvider, ProviderSettings, TestReport};
use crate::Helios;
use crate::error::{Error, Result};
use crate::specialisation::{self, SolverComplexity, SolverPurpose};
use crate::store::providers::{ModelRow, ProviderRow};

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SecretStatus {
    /// Whether a value is stored.
    pub set: bool,
    /// `••••` plus the last four characters.
    pub hint: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ModelView {
    pub id: Uuid,
    pub provider_id: Uuid,
    /// The provider's identifier, sent verbatim.
    pub model_id: String,
    pub display_name: String,
    /// `false` only for models known to answer without safety refusals.
    pub censored: bool,
    /// `false` = suspended: kept, but never used.
    pub enabled: bool,
    pub context_window: Option<i32>,
    /// What the model generates; it only serves agents with one of these purposes.
    pub purposes: Vec<SolverPurpose>,
    /// The complexity levels the model is designated for; it serves no other level.
    pub complexities: Vec<SolverComplexity>,
}

impl From<ModelRow> for ModelView {
    fn from(m: ModelRow) -> Self {
        Self {
            id: m.id,
            provider_id: m.provider_id,
            model_id: m.model_id,
            display_name: m.display_name,
            censored: m.censored,
            enabled: m.enabled,
            context_window: m.context_window,
            purposes: specialisation::parsed(&SolverPurpose::ALL, SolverPurpose::as_str, &m.purposes),
            complexities: specialisation::parsed(&SolverComplexity::ALL, SolverComplexity::as_str, &m.complexities),
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ProviderView {
    pub id: Uuid,
    pub kind: ProviderKind,
    pub name: String,
    pub enabled: bool,
    /// Non-secret settings.
    pub config: BTreeMap<String, String>,
    /// State of each secret field; values are never returned.
    pub credentials: BTreeMap<String, SecretStatus>,
    pub models: Vec<ModelView>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct DiscoveredEntry {
    #[serde(flatten)]
    pub model: DiscoveredModel,
    /// Already configured on this provider.
    pub added: bool,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct NewProvider {
    pub kind: ProviderKind,
    /// Unique, case-insensitive.
    pub name: String,
    #[serde(default)]
    pub config: BTreeMap<String, String>,
    #[serde(default)]
    pub credentials: BTreeMap<String, String>,
    #[serde(default = "yes")]
    pub enabled: bool,
}

#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub struct ProviderUpdate {
    pub name: Option<String>,
    /// Replaces all non-secret settings when present.
    pub config: Option<BTreeMap<String, String>>,
    /// Only the named secrets change; an omitted one keeps its value, an empty string clears it.
    #[serde(default)]
    pub credentials: BTreeMap<String, String>,
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct NewModel {
    pub model_id: String,
    pub display_name: Option<String>,
    #[serde(default = "yes")]
    pub censored: bool,
    #[serde(default = "yes")]
    pub enabled: bool,
    pub context_window: Option<i32>,
    /// At least one; omitted = text only.
    #[serde(default = "text_only")]
    pub purposes: Vec<SolverPurpose>,
    /// At least one; omitted = all three levels.
    #[serde(default = "every_level")]
    pub complexities: Vec<SolverComplexity>,
}

#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub struct ModelUpdate {
    pub display_name: Option<String>,
    pub censored: Option<bool>,
    pub enabled: Option<bool>,
    pub context_window: Option<i32>,
    /// Replaces the purposes; at least one.
    pub purposes: Option<Vec<SolverPurpose>>,
    /// Replaces the complexity levels; at least one.
    pub complexities: Option<Vec<SolverComplexity>>,
}

fn yes() -> bool {
    true
}

fn text_only() -> Vec<SolverPurpose> {
    vec![SolverPurpose::Text]
}

fn every_level() -> Vec<SolverComplexity> {
    SolverComplexity::ALL.to_vec()
}

fn name_of(value: &str, what: &str, max: usize) -> Result<String> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > max {
        return Err(Error::InvalidInput(format!("{what} must be 1–{max} characters")));
    }
    Ok(value.to_string())
}

fn hint(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    // Short values would be mostly revealed by their tail.
    let tail: String = if chars.len() >= 8 { chars[chars.len() - 4..].iter().collect() } else { String::new() };
    format!("••••{tail}")
}

/// Trim values, drop blanks and reject keys the kind does not declare.
fn check_fields(
    d: &ProviderKindDescriptor,
    values: &BTreeMap<String, String>,
    secret: bool,
) -> Result<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    for (key, value) in values {
        let Some(field) = d.fields.iter().find(|f| f.name == key && f.secret == secret) else {
            let what = if secret { "credential" } else { "setting" };
            return Err(Error::InvalidInput(format!("{} has no {what} {key:?}", d.label)));
        };
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        if !field.options.is_empty() && !field.options.contains(&value) {
            return Err(Error::InvalidInput(format!("{key} must be one of: {}", field.options.join(", "))));
        }
        if key == "base_url" && !(value.starts_with("http://") || value.starts_with("https://")) {
            return Err(Error::InvalidInput("base_url must start with http:// or https://".into()));
        }
        // It becomes part of a URL path.
        if key == "billing_organization" && !value.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) {
            return Err(Error::InvalidInput("billing_organization must be an organisation name".into()));
        }
        if key == "max_concurrency" && !value.parse::<u32>().is_ok_and(|n| (1..=64).contains(&n)) {
            return Err(Error::InvalidInput("max_concurrency must be a number from 1 to 64".into()));
        }
        out.insert(key.clone(), value.to_string());
    }
    Ok(out)
}

/// Required fields and the secret an authentication mode needs.
fn check_complete(
    d: &ProviderKindDescriptor,
    config: &BTreeMap<String, String>,
    credentials: &BTreeMap<String, String>,
) -> Result<()> {
    for f in d.fields.iter().filter(|f| f.required) {
        let present = if f.secret {
            credentials.contains_key(f.name)
        } else {
            config.contains_key(f.name) || f.default.is_some()
        };
        if !present {
            return Err(Error::InvalidInput(format!("{} is required", f.label)));
        }
    }
    let needed = match (d.kind.is_cli(), config.get("auth_mode").map(String::as_str)) {
        (true, Some("token")) => Some("oauth_token"),
        (true, Some("api_key")) => Some("api_key"),
        _ => None,
    };
    if let Some(needed) = needed
        && !credentials.contains_key(needed)
    {
        return Err(Error::InvalidInput(format!("this authentication mode needs {needed}")));
    }
    Ok(())
}

impl Helios {
    pub(crate) fn decrypt_credentials(&self, row: &ProviderRow) -> Result<BTreeMap<String, String>> {
        match &row.credentials_enc {
            None => Ok(BTreeMap::new()),
            Some(sealed) => serde_json::from_slice(&self.secrets.decrypt(sealed)?)
                .map_err(|_| Error::Internal("stored credentials are not readable".into())),
        }
    }

    fn encrypt_credentials(&self, credentials: &BTreeMap<String, String>) -> Result<Option<Vec<u8>>> {
        if credentials.is_empty() {
            return Ok(None);
        }
        let plain = serde_json::to_vec(credentials).map_err(|e| Error::Internal(e.to_string()))?;
        self.secrets.encrypt(&plain).map(Some)
    }

    fn provider_view(&self, row: ProviderRow, models: Vec<ModelRow>) -> Result<ProviderView> {
        let kind = ProviderKind::parse(&row.kind)?;
        // Undecryptable credentials (rotated key) show as unset so they can be entered again.
        let stored = self.decrypt_credentials(&row).unwrap_or_else(|e| {
            tracing::warn!(provider = %row.name, error = %e, "credentials unreadable");
            BTreeMap::new()
        });
        let credentials = descriptor(kind)
            .fields
            .iter()
            .filter(|f| f.secret)
            .map(|f| {
                let value = stored.get(f.name);
                (f.name.to_string(), SecretStatus { set: value.is_some(), hint: value.map(|v| hint(v)) })
            })
            .collect();
        Ok(ProviderView {
            id: row.id,
            kind,
            name: row.name,
            enabled: row.enabled,
            config: row.config.0,
            credentials,
            models: models.into_iter().map(ModelView::from).collect(),
            created_at: row.created_at,
            updated_at: row.updated_at,
        })
    }

    pub(crate) async fn provider_row(&self, id: Uuid) -> Result<ProviderRow> {
        self.store.provider(id).await?.ok_or_else(|| Error::NotFound(format!("provider {id} not found")))
    }

    async fn model_row(&self, provider_id: Uuid, id: Uuid) -> Result<ModelRow> {
        self.store
            .model(id)
            .await?
            .filter(|m| m.provider_id == provider_id)
            .ok_or_else(|| Error::NotFound(format!("model {id} not found for this provider")))
    }

    /// A callable instance with the credentials decrypted.
    pub(crate) fn provider_instance(&self, row: &ProviderRow) -> Result<Arc<dyn LlmProvider>> {
        let settings = ProviderSettings {
            id: row.id,
            kind: ProviderKind::parse(&row.kind)?,
            name: row.name.clone(),
            config: row.config.0.clone(),
            credentials: self.decrypt_credentials(row)?,
        };
        Ok(self.providers.build(&settings))
    }

    /// Credentials and reachability check.
    pub async fn test_provider(&self, id: Uuid) -> Result<TestReport> {
        let row = self.provider_row(id).await?;
        Ok(self.provider_instance(&row)?.test().await?)
    }

    /// The provider's own model list, marking those already added.
    pub async fn discover_models(&self, id: Uuid) -> Result<Vec<DiscoveredEntry>> {
        let row = self.provider_row(id).await?;
        let found = self.provider_instance(&row)?.list_models().await?;
        let added = self.store.provider_models(id).await?;
        Ok(found
            .into_iter()
            .map(|model| DiscoveredEntry { added: added.iter().any(|m| m.model_id == model.model_id), model })
            .collect())
    }

    pub async fn list_providers(&self) -> Result<Vec<ProviderView>> {
        let providers = self.store.providers().await?;
        let models = self.store.models().await?;
        providers
            .into_iter()
            .map(|p| {
                let own = models.iter().filter(|m| m.provider_id == p.id).cloned().collect();
                self.provider_view(p, own)
            })
            .collect()
    }

    pub async fn get_provider(&self, id: Uuid) -> Result<ProviderView> {
        let row = self.provider_row(id).await?;
        let models = self.store.provider_models(id).await?;
        self.provider_view(row, models)
    }

    pub async fn create_provider(&self, new: NewProvider) -> Result<ProviderView> {
        let d = descriptor(new.kind);
        let config = check_fields(d, &new.config, false)?;
        let credentials = check_fields(d, &new.credentials, true)?;
        check_complete(d, &config, &credentials)?;
        let row = ProviderRow {
            id: Uuid::new_v4(),
            kind: new.kind.as_str().to_string(),
            name: name_of(&new.name, "name", 80)?,
            config: sqlx::types::Json(config),
            credentials_enc: self.encrypt_credentials(&credentials)?,
            enabled: new.enabled,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        self.store.insert_provider(&row).await.map_err(|e| match e {
            Error::Conflict(_) => Error::Conflict(format!("a provider named {:?} already exists", row.name)),
            other => other,
        })?;
        self.poll_quota(&row).await;
        self.get_provider(row.id).await
    }

    pub async fn update_provider(&self, id: Uuid, update: ProviderUpdate) -> Result<ProviderView> {
        let mut row = self.provider_row(id).await?;
        let d = descriptor(ProviderKind::parse(&row.kind)?);
        if let Some(name) = &update.name {
            row.name = name_of(name, "name", 80)?;
        }
        if let Some(config) = &update.config {
            row.config = sqlx::types::Json(check_fields(d, config, false)?);
        }
        let mut credentials = self.decrypt_credentials(&row).unwrap_or_default();
        let new_values = check_fields(d, &update.credentials, true)?;
        for key in update.credentials.keys() {
            match new_values.get(key) {
                Some(value) => credentials.insert(key.clone(), value.clone()),
                None => credentials.remove(key),
            };
        }
        check_complete(d, &row.config.0, &credentials)?;
        if !update.credentials.is_empty() {
            row.credentials_enc = self.encrypt_credentials(&credentials)?;
        }
        if let Some(enabled) = update.enabled {
            row.enabled = enabled;
        }
        self.store.update_provider(&row).await.map_err(|e| match e {
            Error::Conflict(_) => Error::Conflict(format!("a provider named {:?} already exists", row.name)),
            other => other,
        })?;
        self.poll_quota(&row).await;
        self.get_provider(id).await
    }

    pub async fn delete_provider(&self, id: Uuid) -> Result<()> {
        self.provider_row(id).await?;
        let used = self.store.models_in_settings().await?;
        if self.store.provider_models(id).await?.iter().any(|m| used.contains(&m.id)) {
            return Err(Error::Conflict(
                "the orchestrator settings use a model of this provider; choose another model first".into(),
            ));
        }
        self.store.delete_provider(id).await?;
        Ok(())
    }

    pub async fn list_models(&self, provider_id: Uuid) -> Result<Vec<ModelView>> {
        self.provider_row(provider_id).await?;
        Ok(self.store.provider_models(provider_id).await?.into_iter().map(ModelView::from).collect())
    }

    pub async fn add_model(&self, provider_id: Uuid, new: NewModel) -> Result<ModelView> {
        self.provider_row(provider_id).await?;
        let model_id = name_of(&new.model_id, "model_id", 200)?;
        let display_name = match new.display_name.as_deref().map(str::trim) {
            Some(name) if !name.is_empty() => name_of(name, "display_name", 200)?,
            _ => model_id.clone(),
        };
        let row = ModelRow {
            id: Uuid::new_v4(),
            provider_id,
            model_id,
            display_name,
            censored: new.censored,
            enabled: new.enabled,
            context_window: new.context_window,
            purposes: specialisation::stored(&new.purposes, SolverPurpose::as_str, "purposes")?,
            complexities: specialisation::stored(&new.complexities, SolverComplexity::as_str, "complexities")?,
        };
        self.store.insert_model(&row).await.map_err(|e| match e {
            Error::Conflict(_) => Error::Conflict(format!("model {:?} was already added", row.model_id)),
            other => other,
        })?;
        Ok(row.into())
    }

    pub async fn update_model(&self, provider_id: Uuid, id: Uuid, update: ModelUpdate) -> Result<ModelView> {
        let mut row = self.model_row(provider_id, id).await?;
        let used = self.store.models_in_settings().await?;
        if let Some(name) = &update.display_name {
            row.display_name = name_of(name, "display_name", 200)?;
        }
        if let Some(censored) = update.censored {
            row.censored = censored;
        }
        if let Some(enabled) = update.enabled {
            if !enabled && used.contains(&id) {
                return Err(Error::Conflict("the orchestrator settings use this model; choose another first".into()));
            }
            row.enabled = enabled;
        }
        if update.context_window.is_some() {
            row.context_window = update.context_window;
        }
        if let Some(purposes) = &update.purposes {
            row.purposes = specialisation::stored(purposes, SolverPurpose::as_str, "purposes")?;
        }
        if let Some(complexities) = &update.complexities {
            row.complexities = specialisation::stored(complexities, SolverComplexity::as_str, "complexities")?;
        }
        self.store.update_model(&row).await?;
        Ok(row.into())
    }

    pub async fn remove_model(&self, provider_id: Uuid, id: Uuid) -> Result<()> {
        self.model_row(provider_id, id).await?;
        if self.store.models_in_settings().await?.contains(&id) {
            return Err(Error::Conflict("the orchestrator settings use this model; choose another first".into()));
        }
        self.store.delete_model(id).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn hints_reveal_at_most_four_characters_of_long_values() {
        assert_eq!(hint("hf_abcdefgh1234"), "••••1234");
        assert_eq!(hint("short"), "••••");
    }

    #[test]
    fn fields_are_checked_against_the_descriptor() {
        let hf = descriptor(ProviderKind::Huggingface);
        assert!(check_fields(hf, &map(&[("nope", "x")]), false).is_err());
        // A secret may not be smuggled into the readable settings.
        assert!(check_fields(hf, &map(&[("token", "x")]), false).is_err());
        assert!(check_fields(hf, &map(&[("base_url", "ftp://x")]), false).is_err());
        assert!(check_complete(hf, &map(&[]), &map(&[])).is_err());
        check_complete(hf, &map(&[]), &map(&[("token", "t")])).unwrap();

        let claude = descriptor(ProviderKind::ClaudeCodeCli);
        assert!(check_fields(claude, &map(&[("auth_mode", "magic")]), false).is_err());
        assert!(check_complete(claude, &map(&[("auth_mode", "token")]), &map(&[])).is_err());
        check_complete(claude, &map(&[]), &map(&[])).unwrap();
    }
}
