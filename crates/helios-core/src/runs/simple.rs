//! A SIMPLE text run the orchestrator's model can serve: it answers the user directly, as the
//! persona. Every other SIMPLE run is delegated to a worker like a COMPLEX one (complex.rs), so the
//! persona, the conversation and the client's tools never reach another model.

use serde_json::json;
use uuid::Uuid;

use super::RunStatus;
use super::agent_loop::Loop;
use super::context::RunContext;
use super::events::RunEvent;
use super::execute::Outcome;
use super::suspend::{Stage, Suspended};
use crate::error::{Error, Result};
use crate::memory::{Snippet, context_block};
use crate::orchestrator::plan::{Plan, PlanAgent};
use crate::orchestrator::prompts;
use crate::providers::{ChatCall, Message, Purpose};
use crate::specialisation::SolverPurpose;

impl RunContext {
    /// Whether the orchestrator's model is designated and available for this text task.
    pub(crate) async fn answers_itself(&self, agent: &PlanAgent) -> Result<bool> {
        let orchestrator = self.settings.orchestrator.model.id;
        Ok(agent.solver_purpose == SolverPurpose::Text
            && self.candidates(agent).await?.iter().any(|m| m.model.id == orchestrator))
    }

    pub(crate) async fn simple(&self, plan: &Plan, agent_id: Uuid, memory: &[Snippet]) -> Result<Outcome> {
        let agent = plan.agents.first().ok_or_else(|| Error::Internal("a plan without agents".into()))?;
        let mut system = prompts::simple(&self.agent, &agent.system_prompt, self.request.instructions.as_deref());
        if let Some(context) = context_block(memory) {
            system.push_str("\n\n");
            system.push_str(&context);
        }
        let mut messages = vec![Message::system(system)];
        messages.extend(self.request.history.iter().cloned());
        self.simple_call(agent, agent_id, messages, plan.complexity.as_str(), "orchestrator").await
    }

    /// The agent's user-facing conversation, new or resumed after client tool results.
    pub(crate) async fn simple_call(
        &self,
        agent: &PlanAgent,
        agent_id: Uuid,
        messages: Vec<Message>,
        complexity: &str,
        reason: &str,
    ) -> Result<Outcome> {
        self.status(RunStatus::ExecutingSimple).await;
        let model = &self.settings.orchestrator;
        let span = self.trace.span(format!("agent {} {}", agent.step, agent.role));
        span.trace.decision(
            "model_selected",
            json!({
                "step": agent.step, "model": model.label(), "reason": reason,
                "solver_purpose": agent.solver_purpose, "solver_complexity": agent.solver_complexity,
            }),
        );
        let store = &self.app.store;
        store.start_run_agent(agent_id, model.model.id, &model.label()).await?;

        let mut call = ChatCall::new("", Purpose::Worker, messages);
        call.sampling = self.request.sampling.clone();
        call.response_format = self.request.response_format.clone();
        let toolset = match self.grant(agent, model, &span.trace, &mut call).await {
            Ok(toolset) => toolset,
            Err(e) => {
                store.finish_run_agent(agent_id, "failed", None, Some(&e.to_string())).await?;
                span.finish("error");
                return Err(e);
            }
        };
        let client_tools = self.offer_client_tools(&mut call, model.instance.descriptor().capabilities.tool_calls);

        let events = &self.handle.events;
        let conversation = Loop {
            run: self,
            model,
            trace: &span.trace,
            run_agent_id: Some(agent_id),
            cancel: self.cancel().clone(),
            executor: &toolset,
            client_tools,
            probe: None,
        };
        let result = conversation.run(call, |text| events.push(RunEvent::Delta(text.to_string()))).await;
        match result {
            Ok(outcome) => {
                let tool_calls = outcome.completion.tool_calls;
                let suspend = (!tool_calls.is_empty()).then(|| Suspended {
                    stage: Stage::Simple { agent_id, agent: Box::new(agent.clone()) },
                    complexity: complexity.to_string(),
                    messages: outcome.messages,
                    tool_call_ids: tool_calls.iter().map(|c| c.id.clone()).collect(),
                    usage: Default::default(),
                });
                if suspend.is_none() {
                    let text = span.trace.redactor.text(&outcome.completion.text);
                    store.finish_run_agent(agent_id, "succeeded", Some(&text), None).await?;
                }
                span.finish("ok");
                Ok(Outcome {
                    status: RunStatus::Completed,
                    complexity: Some(complexity.to_string()),
                    finish_reason: outcome.completion.finish_reason,
                    tool_calls,
                    suspend,
                })
            }
            Err(e) => {
                let message = span.trace.redactor.text(&e.message);
                store.finish_run_agent(agent_id, "failed", None, Some(&message)).await?;
                span.finish("error");
                Err(e.into())
            }
        }
    }
}
