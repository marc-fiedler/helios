//! Which model serves an agent (docs/ORCHESTRATOR.md §5). Nobody configures a worker model: every
//! available model of every provider is a candidate, and they take turns. A censored model never
//! stands in for an uncensored one, and every choice is traced with its reason.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use chrono::Utc;
use uuid::Uuid;

use super::settings::ResolvedModel;
use crate::error::{Error, Result};
use crate::runs::context::RunContext;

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

impl RunContext {
    /// The models that can work right now: not suspended (they would not be in the pool), uncensored
    /// if asked for, and on a provider that has credits or usage left.
    pub(crate) async fn candidates(&self, uncensored: bool) -> Result<Vec<&ResolvedModel>> {
        let suitable: Vec<&ResolvedModel> =
            self.settings.pool.iter().filter(|m| !uncensored || !m.model.censored).collect();
        if suitable.is_empty() {
            return Err(if uncensored {
                Error::NoUncensoredModel(
                    "the plan needs an uncensored model, but no model that is marked uncensored and not suspended \
                     exists"
                        .into(),
                )
            } else {
                Error::NotConfigured("every model is suspended or its provider disabled".into())
            });
        }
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
            return Err(Error::RateLimited("every suitable provider has used up its credits or quota".into()));
        }
        Ok(available)
    }

    /// The model for one agent and why: `uncensored`, `rotation` or `resumed`.
    ///
    /// `client_tools`: the agent talks to a client that offers functions, so models that can call
    /// them are preferred. `pinned`: the model a suspended agent was working with.
    pub(crate) async fn model_for(
        &self,
        uncensored: bool,
        client_tools: bool,
        pinned: Option<Uuid>,
    ) -> Result<(&ResolvedModel, &'static str)> {
        let mut candidates = self.candidates(uncensored).await?;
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
        Ok((candidates[index], if uncensored { "uncensored" } else { "rotation" }))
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
