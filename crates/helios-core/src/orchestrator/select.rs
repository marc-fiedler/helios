//! Which model serves an agent (docs/ORCHESTRATOR.md §5). Nobody configures a worker model: every
//! available model that is designated for the agent's purpose and complexity is a candidate, and
//! they take turns. Nothing stands in: not a censored model for an uncensored one, not another
//! purpose, not a lower or higher complexity level. Every choice is traced with its reason.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use chrono::Utc;
use uuid::Uuid;

use super::plan::PlanAgent;
use super::settings::ResolvedModel;
use crate::error::{Error, Result};
use crate::runs::context::RunContext;
use crate::specialisation::{SolverComplexity, SolverPurpose};

/// Least recently used first, remembered for the life of the process.
#[derive(Default)]
pub struct Rotation {
    state: Mutex<(u64, HashMap<Uuid, u64>)>,
}

impl Rotation {
    /// The index of the model whose turn it is. Among equally long unused ones `first` wins, then
    /// the order of `ids`.
    pub fn pick(&self, ids: &[Uuid], first: Uuid) -> Option<usize> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let (turn, used) = &mut *state;
        let index = (0..ids.len()).min_by_key(|&i| (used.get(&ids[i]).copied().unwrap_or(0), ids[i] != first))?;
        *turn += 1;
        used.insert(ids[index], *turn);
        Some(index)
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

    /// The model for one agent and why: `uncensored`, `rotation` or `resumed`.
    ///
    /// `client_tools`: the agent talks to a client that offers functions, so models that can call
    /// them are preferred. `pinned`: the model a suspended agent was working with.
    pub(crate) async fn model_for(
        &self,
        agent: &PlanAgent,
        client_tools: bool,
        pinned: Option<Uuid>,
    ) -> Result<(&ResolvedModel, &'static str)> {
        let mut candidates = self.candidates(agent).await?;
        if let Some(model) = pinned.and_then(|id| candidates.iter().find(|m| m.model.id == id)) {
            return Ok((model, "resumed"));
        }
        if client_tools {
            let able: Vec<&ResolvedModel> =
                candidates.iter().copied().filter(|m| m.instance.descriptor().capabilities.tool_calls).collect();
            if !able.is_empty() {
                candidates = able;
            }
        }
        let ids: Vec<Uuid> = candidates.iter().map(|m| m.model.id).collect();
        let index = self
            .app
            .rotation
            .pick(&ids, self.settings.orchestrator.model.id)
            .ok_or_else(|| Error::Internal("no model to choose from".into()))?;
        Ok((candidates[index], if agent.requires_uncensored { "uncensored" } else { "rotation" }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_take_turns_starting_with_the_preferred_one() {
        let rotation = Rotation::default();
        let ids = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
        let picks: Vec<usize> = (0..6).map(|_| rotation.pick(&ids, ids[1]).unwrap()).collect();
        assert_eq!(picks, [1, 0, 2, 1, 0, 2]);
        // A model that was never used goes before all used ones.
        let newcomer = [ids[0], Uuid::new_v4()];
        assert_eq!(rotation.pick(&newcomer, ids[0]), Some(1));
        assert_eq!(rotation.pick(&[], ids[0]), None);
    }
}
