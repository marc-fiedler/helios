//! Which model serves an agent (docs/ORCHESTRATOR.md §5). Nobody configures a worker model: every
//! available model that is designated for the agent's purpose and complexity is a candidate. One is
//! tried at a time, preferring what is already awake; the next only when it does not answer.
//! Nothing stands in: not a censored model for an uncensored one, not another purpose, not a lower
//! or higher complexity level. Every choice is traced with its reason.

use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::Utc;
use serde_json::json;
use tokio::sync::OwnedMutexGuard;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::activity::ModelActivity;
use super::plan::PlanAgent;
use super::settings::ResolvedModel;
use crate::error::{Error, Result};
use crate::providers::{ChatEvent, ProviderError, ProviderErrorKind};
use crate::runs::context::RunContext;
use crate::specialisation::{SolverComplexity, SolverPurpose};
use crate::trace::RunTrace;

/// What one attempt's model has sent so far.
#[derive(Default)]
pub struct Probe {
    responded: CancellationToken,
    produced: AtomicBool,
}

impl Probe {
    pub(crate) fn see(&self, event: &ChatEvent) {
        self.responded.cancel();
        if matches!(
            event,
            ChatEvent::TextDelta(_) | ChatEvent::Media(_) | ChatEvent::ToolCall(_) | ChatEvent::ExternalTool { .. }
        ) {
            self.produced.store(true, Ordering::SeqCst);
        }
    }

    /// Text reached someone or a tool ran: another model must not start over.
    fn produced(&self) -> bool {
        self.produced.load(Ordering::SeqCst)
    }
}

/// The candidates for one agent that were not tried yet.
pub(crate) struct Choice<'a> {
    run: &'a RunContext,
    untried: Vec<&'a ResolvedModel>,
    uncensored: bool,
}

/// The model to try now.
pub(crate) struct Pick<'a> {
    pub model: &'a ResolvedModel,
    /// `uncensored`, `orchestrator`, `recently_used` or `best_record`.
    pub reason: &'static str,
    pub probe: Arc<Probe>,
    /// Set while this attempt wakes a sleeping model.
    wake: Option<OwnedMutexGuard<()>>,
    has_fallback: bool,
}

impl<'a> Choice<'a> {
    fn best(&mut self) -> Option<&'a ResolvedModel> {
        let (activity, preferred) = (&self.run.app.activity, self.run.settings.orchestrator.model.id);
        self.untried.sort_by_key(|m| activity.rank(m.model.id, preferred));
        self.untried.first().copied()
    }

    /// The next model to try; `None` when all were. Waits while another sleeping model is woken,
    /// after which a model that is awake by then may be the better choice.
    pub(crate) async fn next(&mut self) -> Result<Option<Pick<'a>>, ProviderError> {
        let activity = &self.run.app.activity;
        let Some(mut model) = self.best() else { return Ok(None) };
        let mut wake = None;
        if !activity.is_warm(model.model.id) {
            let turn = tokio::select! {
                _ = self.run.cancel().cancelled() => return Err(ProviderError::cancelled()),
                turn = activity.wake_turn() => turn,
            };
            model = self.best().unwrap_or(model);
            if !activity.is_warm(model.model.id) {
                wake = Some(turn);
            }
        }
        let id = model.model.id;
        let reason = if self.uncensored {
            "uncensored"
        } else if id == self.run.settings.orchestrator.model.id {
            "orchestrator"
        } else if activity.is_warm(id) {
            "recently_used"
        } else {
            "best_record"
        };
        self.untried.retain(|m| m.model.id != id);
        let has_fallback = !self.untried.is_empty();
        Ok(Some(Pick { model, reason, probe: Arc::default(), wake, has_fallback }))
    }

    /// Whether another model may take over from `pick`, which failed with `error`. Traced.
    pub(crate) fn replaces(&self, pick: &Pick<'_>, error: &ProviderError, step: u32, trace: &RunTrace) -> bool {
        if error.kind == ProviderErrorKind::Cancelled || self.run.cancel().is_cancelled() {
            return false;
        }
        // A bad request is about this request, not about the model's health.
        if error.kind != ProviderErrorKind::BadRequest {
            self.run.app.activity.failed(pick.model.model.id);
        }
        if pick.probe.produced() || !pick.has_fallback {
            return false;
        }
        trace.decision(
            "model_failed_over",
            json!({ "step": step, "model": pick.model.label(), "reason": trace.redactor.text(&error.message) }),
        );
        true
    }
}

impl Pick<'_> {
    /// Drive `work`, the conversation with this model. While there is a model to fall back to, one
    /// that sends nothing within `timeout` is given up on.
    pub(crate) async fn watch<T>(
        &mut self,
        activity: &ModelActivity,
        timeout: std::time::Duration,
        work: impl Future<Output = Result<T, ProviderError>>,
    ) -> Result<T, ProviderError> {
        tokio::pin!(work);
        tokio::select! {
            biased;
            result = &mut work => result,
            _ = self.probe.responded.cancelled() => {
                // Awake: others may be woken, or join this one.
                self.wake = None;
                work.await
            }
            _ = tokio::time::sleep(timeout), if self.has_fallback => {
                activity.count(self.model.model.id, false);
                Err(ProviderError::new(
                    ProviderErrorKind::Connect,
                    format!("the model did not respond within {} seconds", timeout.as_secs()),
                ))
            }
        }
    }
}

/// The models of `pool` that are designated for what `agent` needs, or why there is none.
fn suitable<'a>(pool: &'a [ResolvedModel], agent: &PlanAgent) -> Result<Vec<&'a ResolvedModel>> {
    if pool.is_empty() {
        return Err(Error::NotConfigured("every model is suspended or its provider disabled".into()));
    }
    let uncensored = agent.requires_uncensored;
    let allowed: Vec<&ResolvedModel> = pool.iter().filter(|m| !uncensored || !m.model.censored).collect();
    if allowed.is_empty() {
        return Err(Error::NoUncensoredModel(
            "the plan needs an uncensored model, but no model that is marked uncensored and not suspended exists"
                .into(),
        ));
    }
    let (purpose, level) = (agent.solver_purpose, agent.solver_complexity);
    let who = format!("agent {} ({:?})", agent.step, agent.role);
    let kind = if uncensored { "active uncensored model" } else { "active model" };
    let for_purpose: Vec<&ResolvedModel> =
        allowed.into_iter().filter(|m| m.model.purposes.iter().any(|p| p == purpose.as_str())).collect();
    if for_purpose.is_empty() {
        return Err(Error::NoSuitableModel(format!(
            "No model can serve {who}: it needs {}, but no {kind} is designated for that purpose. \
             Designate a model for it on the Providers page.",
            purpose.label()
        )));
    }
    let levels: Vec<&str> = SolverComplexity::ALL
        .iter()
        .map(|c| c.as_str())
        .filter(|c| for_purpose.iter().any(|m| m.model.complexities.iter().any(|have| have == c)))
        .collect();
    let matching: Vec<&ResolvedModel> =
        for_purpose.into_iter().filter(|m| m.model.complexities.iter().any(|c| c == level.as_str())).collect();
    if matching.is_empty() {
        return Err(Error::NoSuitableModel(format!(
            "No model can serve {who}: it needs {} at {} complexity, but every {kind} for that purpose is designated \
             for {} only. A lower or higher level is never used instead. Designate a model for {} complexity on the \
             Providers page.",
            purpose.label(),
            level.as_str(),
            levels.join(" and "),
            level.as_str()
        )));
    }
    Ok(matching)
}

fn describe(uncensored: bool, purpose: SolverPurpose, level: SolverComplexity) -> String {
    let uncensored = if uncensored { "uncensored, " } else { "" };
    format!("{uncensored}{}, {} complexity", purpose.label(), level.as_str())
}

impl RunContext {
    /// The models that can work for `agent` right now: not suspended (they would not be in the
    /// pool), uncensored if asked for, designated for its purpose and complexity, and on a provider
    /// that has credits or usage left.
    pub(crate) async fn candidates(&self, agent: &PlanAgent) -> Result<Vec<&ResolvedModel>> {
        let suitable = suitable(&self.settings.pool, agent)?;
        let providers: HashSet<Uuid> = suitable.iter().map(|m| m.provider.id).collect();
        let mut used_up = HashSet::new();
        for id in providers {
            let quota = self.app.store.latest_quota(id).await?;
            if quota.is_some_and(|q| q.snapshot().exhausted(Utc::now())) {
                used_up.insert(id);
            }
        }
        let available: Vec<&ResolvedModel> =
            suitable.into_iter().filter(|m| !used_up.contains(&m.provider.id)).collect();
        if available.is_empty() {
            return Err(Error::RateLimited(format!(
                "every suitable provider has used up its credits or quota (agent {} needs {})",
                agent.step,
                describe(agent.requires_uncensored, agent.solver_purpose, agent.solver_complexity)
            )));
        }
        Ok(available)
    }

    /// The models to try for one agent, one at a time.
    pub(crate) async fn choose(&self, agent: &PlanAgent) -> Result<Choice<'_>> {
        let untried = self.candidates(agent).await?;
        Ok(Choice { run: self, untried, uncensored: agent.requires_uncensored })
    }
}
