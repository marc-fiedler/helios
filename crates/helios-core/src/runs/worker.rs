//! One worker agent: model selection, tool mounting, tool loop, output.

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::agent_loop::Loop;
use super::context::RunContext;
use crate::memory::{Snippet, context_block};
use crate::orchestrator::plan::PlanAgent;
use crate::orchestrator::prompts;
use crate::providers::{ChatCall, Message, Purpose, Role};
use crate::trace::RunTrace;

/// How much earlier conversation a worker sees.
const EARLIER_MESSAGES: usize = 6;
const EARLIER_CHARS: usize = 2_000;

impl RunContext {
    /// The few turns before the current request, as text.
    fn earlier_conversation(&self) -> String {
        let history = &self.request.history;
        let last_user = history.iter().rposition(|m| m.role == Role::User).unwrap_or(0);
        let from = last_user.saturating_sub(EARLIER_MESSAGES);
        history[from..last_user]
            .iter()
            .filter(|m| matches!(m.role, Role::User | Role::Assistant) && !m.plain_text().is_empty())
            .map(|m| {
                let text: String = m.plain_text().chars().take(EARLIER_CHARS).collect();
                format!("{}: {text}", m.role.as_str())
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Run one agent to its output. Errors are returned as text for the schedule and the trace.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn worker(
        &self,
        agent: &PlanAgent,
        agent_id: Uuid,
        inputs: Value,
        memory: &[Snippet],
        trace: &RunTrace,
        cancel: CancellationToken,
    ) -> Result<(String, Vec<String>), String> {
        let text = |e: crate::Error| trace.redactor.text(&e.to_string());
        let (model, reason) =
            self.model_for(agent, false, None).await.map_err(|e| format!("{}: {}", e.code(), text(e)))?;
        trace.decision(
            "model_selected",
            json!({
                "step": agent.step, "model": model.label(), "reason": reason,
                "solver_purpose": agent.solver_purpose, "solver_complexity": agent.solver_complexity,
            }),
        );
        self.app.store.start_run_agent(agent_id, model.model.id, &model.label()).await.map_err(text)?;

        let memory = context_block(memory);
        let input = prompts::worker_input(
            &self.request.last_user_text(),
            &self.earlier_conversation(),
            memory.as_deref(),
            &inputs,
        );
        let messages = vec![Message::system(prompts::worker(&agent.system_prompt)), Message::user(input)];
        let mut call = ChatCall::new("", Purpose::Worker, messages);
        let toolset = self.grant(agent, model, trace, &mut call).await.map_err(text)?;
        let conversation = Loop {
            run: self,
            model,
            trace,
            run_agent_id: Some(agent_id),
            cancel,
            executor: &toolset,
            client_tools: Vec::new(),
        };
        let outcome = conversation.run(call, |_| ()).await.map_err(|e| trace.redactor.text(&e.message))?;
        Ok((outcome.completion.text, outcome.tools_used))
    }
}
