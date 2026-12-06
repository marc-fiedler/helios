//! One worker agent: model selection, tool mounting, tool loop, output. A worker is told its own
//! task and nothing about the request, the persona or the plan around it; the orchestrator keeps
//! those and phrases the answer.

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::agent_loop::Loop;
use super::context::RunContext;
use crate::mcp::toolset::McpToolset;
use crate::orchestrator::plan::PlanAgent;
use crate::orchestrator::prompts;
use crate::providers::{ChatCall, Message, Purpose, Role};
use crate::specialisation::SolverPurpose;
use crate::trace::RunTrace;

/// Stands for a picture a model produced without saying anything.
const DELIVERED: &str = "The requested file was generated and shown to the user.";

impl RunContext {
    /// The task's own messages. Pictures the user attached go along to a text worker, which may
    /// have to look at them.
    fn worker_messages(&self, agent: &PlanAgent, inputs: &[String]) -> Vec<Message> {
        if agent.solver_purpose == SolverPurpose::Image {
            return vec![Message::user(prompts::image_prompt(&agent.system_prompt, inputs))];
        }
        let input = prompts::worker_input(inputs);
        let mut message = Message::user(input.clone());
        let last_user = self.request.history.iter().rev().find(|m| m.role == Role::User);
        let pictures: Vec<Value> = last_user
            .and_then(|m| m.content.as_array())
            .map(|parts| parts.iter().filter(|p| p["type"] == "image_url").cloned().collect())
            .unwrap_or_default();
        if !pictures.is_empty() {
            let mut parts = vec![json!({ "type": "text", "text": input })];
            parts.extend(pictures);
            message.content = Value::Array(parts);
        }
        vec![Message::system(prompts::worker(&agent.system_prompt)), message]
    }

    /// Run one agent to its output. Errors are returned as text for the schedule and the trace.
    pub(crate) async fn worker(
        &self,
        agent: &PlanAgent,
        agent_id: Uuid,
        inputs: &[String],
        trace: &RunTrace,
        cancel: CancellationToken,
    ) -> Result<(String, Vec<String>), String> {
        let text = |e: crate::Error| trace.redactor.text(&e.to_string());
        let model_error = |e: crate::Error| format!("{}: {}", e.code(), text(e));
        let mut choice = self.choose(agent).await.map_err(model_error)?;
        let messages = self.worker_messages(agent, inputs);
        let image = agent.solver_purpose == SolverPurpose::Image;
        let failed = |e: crate::providers::ProviderError| trace.redactor.text(&e.message);
        let mut last_error = None;
        let outcome = loop {
            let Some(mut pick) = choice.next().await.map_err(failed)? else {
                return Err(last_error.map_or_else(|| "no model to choose from".to_string(), failed));
            };
            let model = pick.model;
            trace.decision(
                "model_selected",
                json!({
                    "step": agent.step, "model": model.label(), "reason": pick.reason,
                    "solver_purpose": agent.solver_purpose, "solver_complexity": agent.solver_complexity,
                }),
            );
            self.app.store.start_run_agent(agent_id, model.model.id, &model.label()).await.map_err(text)?;

            let mut call = ChatCall::new("", Purpose::Worker, messages.clone());
            call.generate_image = image;
            // A picture model cannot use tools.
            let toolset = if image {
                McpToolset::default()
            } else {
                self.grant(agent, model, trace, &mut call).await.map_err(text)?
            };
            let conversation = Loop {
                run: self,
                model,
                trace,
                run_agent_id: Some(agent_id),
                cancel: cancel.clone(),
                executor: &toolset,
                client_tools: Vec::new(),
                probe: Some(pick.probe.clone()),
            };
            match pick
                .watch(&self.app.activity, self.app.config.model_response_timeout, conversation.run(call, |_| ()))
                .await
            {
                Ok(outcome) => break outcome,
                Err(e) if choice.replaces(&pick, &e, agent.step, trace) => last_error = Some(e),
                Err(e) => return Err(failed(e)),
            }
        };
        let mut output = outcome.completion.text;
        if output.trim().is_empty() && !outcome.completion.media.is_empty() {
            output = DELIVERED.into();
        }
        Ok((output, outcome.tools_used))
    }
}
