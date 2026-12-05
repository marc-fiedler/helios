//! Orchestrator settings (docs/ORCHESTRATOR.md §1) and the models they resolve to.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::Helios;
use crate::error::{Error, Result};
use crate::providers::LlmProvider;
use crate::store::providers::{ModelRow, ProviderRow};
use crate::store::settings::SettingsRow;

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct OrchestratorUpdate {
    /// A configured model (row id).
    pub orchestrator_model_id: Uuid,
    /// Policy and house rules. The persona comes from the Gravity Agent.
    pub system_prompt: String,
    /// Model for workers; empty = the orchestrator model.
    #[serde(default)]
    pub worker_model_id: Option<Uuid>,
    /// Model for agents that require an uncensored one; must have `censored = false`.
    #[serde(default)]
    pub uncensored_model_id: Option<Uuid>,
    /// Name of a Gravity Skill holding the planning protocol; empty = built-in.
    #[serde(default)]
    pub protocol_skill: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct OrchestratorView {
    /// `/v1/chat/completions` answers 503 until settings were saved.
    pub configured: bool,
    pub settings: Option<OrchestratorUpdate>,
    pub updated_at: Option<DateTime<Utc>>,
}

/// A configured model together with a callable provider.
#[derive(Clone)]
pub struct ResolvedModel {
    pub model: ModelRow,
    pub provider: ProviderRow,
    pub instance: Arc<dyn LlmProvider>,
}

impl ResolvedModel {
    pub fn label(&self) -> String {
        format!("{} · {}", self.provider.name, self.model.model_id)
    }
}

/// Everything a run needs from the settings, resolved at its start.
#[derive(Clone)]
pub struct RunSettings {
    pub system_prompt: String,
    pub protocol_skill: Option<String>,
    pub orchestrator: ResolvedModel,
    /// `None` = workers use the orchestrator model.
    pub worker: Option<ResolvedModel>,
    pub uncensored: Option<ResolvedModel>,
}

impl Helios {
    pub(crate) async fn uncensored_setting(&self) -> Result<Option<Uuid>> {
        Ok(self.store.settings().await?.and_then(|s| s.uncensored_model_id))
    }

    pub async fn orchestrator_settings(&self) -> Result<OrchestratorView> {
        let row = self.store.settings().await?;
        Ok(OrchestratorView {
            configured: row.is_some(),
            updated_at: row.as_ref().map(|r| r.updated_at),
            settings: row.map(|r| OrchestratorUpdate {
                orchestrator_model_id: r.orchestrator_model_id,
                system_prompt: r.system_prompt,
                worker_model_id: r.worker_model_id,
                uncensored_model_id: r.uncensored_model_id,
                protocol_skill: r.protocol_skill,
            }),
        })
    }

    /// Back to "not configured".
    pub async fn reset_orchestrator_settings(&self) -> Result<()> {
        self.store.delete_settings().await
    }

    /// An enabled model of an enabled provider.
    pub(crate) async fn resolve_model(&self, id: Uuid) -> Result<ResolvedModel> {
        let model = self.store.model(id).await?.ok_or_else(|| Error::NotFound(format!("model {id} does not exist")))?;
        let provider = self.provider_row(model.provider_id).await?;
        if !model.enabled || !provider.enabled {
            return Err(Error::NotConfigured(format!(
                "model {:?} of provider {:?} is disabled",
                model.display_name, provider.name
            )));
        }
        let instance = self.provider_instance(&provider)?;
        Ok(ResolvedModel { model, provider, instance })
    }

    pub async fn save_orchestrator_settings(&self, update: OrchestratorUpdate) -> Result<OrchestratorView> {
        let invalid = |e: Error| Error::InvalidInput(e.to_string());
        if update.system_prompt.trim().is_empty() || update.system_prompt.chars().count() > 100_000 {
            return Err(Error::InvalidInput("system_prompt must be 1–100000 characters".into()));
        }
        self.resolve_model(update.orchestrator_model_id).await.map_err(invalid)?;
        if let Some(id) = update.worker_model_id {
            self.resolve_model(id).await.map_err(invalid)?;
        }
        if let Some(id) = update.uncensored_model_id
            && self.resolve_model(id).await.map_err(invalid)?.model.censored
        {
            return Err(Error::InvalidInput("the uncensored model must have censored = false".into()));
        }
        let row = SettingsRow {
            orchestrator_model_id: update.orchestrator_model_id,
            system_prompt: update.system_prompt,
            worker_model_id: update.worker_model_id,
            uncensored_model_id: update.uncensored_model_id,
            protocol_skill: update.protocol_skill.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
            updated_at: Utc::now(),
        };
        self.store.save_settings(&row).await?;
        self.orchestrator_settings().await
    }

    /// The models of a run; `not_configured` until an orchestrator model was saved.
    pub(crate) async fn run_settings(&self) -> Result<RunSettings> {
        let row = self.store.settings().await?.ok_or_else(|| {
            Error::NotConfigured("no orchestrator model is configured yet (Orchestrator page)".into())
        })?;
        let orchestrator = self.resolve_model(row.orchestrator_model_id).await?;
        let worker = match row.worker_model_id {
            Some(id) => Some(self.resolve_model(id).await?),
            None => None,
        };
        // A broken uncensored model only matters to plans that need it.
        let uncensored = match row.uncensored_model_id {
            Some(id) => self.resolve_model(id).await.ok().filter(|m| !m.model.censored),
            None => None,
        };
        Ok(RunSettings {
            system_prompt: row.system_prompt,
            protocol_skill: row.protocol_skill,
            orchestrator,
            worker,
            uncensored,
        })
    }
}
