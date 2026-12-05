//! Which model serves an agent (docs/ORCHESTRATOR.md §5). There is no silent fallback.

use chrono::Utc;

use super::plan::PlanAgent;
use super::settings::{ResolvedModel, RunSettings};
use crate::error::{Error, Result};
use crate::runs::context::RunContext;

/// The model and why: `uncensored`, `worker_default` or `orchestrator_default`.
pub fn select<'a>(settings: &'a RunSettings, agent: &PlanAgent) -> Result<(&'a ResolvedModel, &'static str)> {
    if agent.requires_uncensored {
        return settings.uncensored.as_ref().map(|m| (m, "uncensored")).ok_or_else(|| {
            Error::NoUncensoredModel("the plan needs an uncensored model but none is configured".into())
        });
    }
    Ok(match &settings.worker {
        Some(worker) => (worker, "worker_default"),
        None => (&settings.orchestrator, "orchestrator_default"),
    })
}

impl RunContext {
    /// [`select`] plus the quota check.
    pub async fn model_for(&self, agent: &PlanAgent) -> Result<(&ResolvedModel, &'static str)> {
        let (model, reason) = select(&self.settings, agent)?;
        let quota = self.app.store.latest_quota(model.provider.id).await?;
        if quota.is_some_and(|q| q.snapshot().exhausted(Utc::now())) {
            return Err(Error::RateLimited(format!("the quota of provider {:?} is used up", model.provider.name)));
        }
        Ok((model, reason))
    }
}
