//! A delegated run: execute the workers' graph, then the orchestrator phrases the answer. A COMPLEX
//! request is acknowledged while the workers start.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::json;
use tokio::time::Instant;
use uuid::Uuid;

use super::RunStatus;
use super::agent_loop::Loop;
use super::aggregate::{AgentFacts, aggregate, completed_with_errors};
use super::context::RunContext;
use super::events::{RunEvent, RunSummary};
use super::execute::Outcome;
use super::scheduler::{Limits, Node, Schedule, schedule};
use super::suspend::{Stage, Suspended};
use crate::error::{Error, Result};
use crate::mcp::toolset::McpToolset;
use crate::memory::{Snippet, context_block};
use crate::orchestrator::plan::{Complexity, Plan};
use crate::orchestrator::prompts;
use crate::providers::{ChatCall, FinishReason, Message, Purpose};

impl RunContext {
    /// Never fails the run: a missing acknowledgement is only traced.
    async fn acknowledge(&self, plan: &Plan) {
        let span = self.trace.span("ack");
        let messages = vec![
            Message::system(prompts::acknowledgement(&self.agent)),
            Message::user(prompts::acknowledgement_request(&self.request.last_user_text(), &plan.reasoning)),
        ];
        let call = ChatCall::new("", Purpose::Ack, messages);
        let events = &self.handle.events;
        let result = self
            .call(&self.settings.orchestrator, call, None, self.cancel().clone(), &span.trace, None, |text| {
                events.push(RunEvent::Delta(text.to_string()));
            })
            .await;
        match result {
            Ok(_) => span.finish("ok"),
            Err(e) => {
                span.trace.event("error", json!({ "code": "upstream_error", "message": e.message, "where": "ack" }));
                span.finish("error");
            }
        }
        if !self.cancel().is_cancelled() {
            events.push(RunEvent::Acknowledged(RunSummary {
                status: RunStatus::Running,
                complexity: Some(plan.complexity.as_str().to_string()),
                finish_reason: FinishReason::Stop,
                usage: self.usage(),
            }));
            self.status(RunStatus::Executing).await;
        }
    }

    async fn execute_agents(
        &self,
        plan: &Plan,
        ids: &[Uuid],
        deadline: Instant,
    ) -> (Schedule, HashMap<u32, AgentFacts>) {
        let span = self.trace.span("execute");
        let trace = &span.trace;
        let nodes: Vec<Node> =
            plan.agents.iter().map(|a| Node { step: a.step, waits_for: a.wait_for_agent.clone() }).collect();
        let by_step: HashMap<u32, (usize, Uuid)> =
            plan.agents.iter().enumerate().zip(ids).map(|((i, a), id)| (a.step, (i, *id))).collect();
        let outputs: Arc<Mutex<HashMap<u32, String>>> = Arc::default();
        let facts: Mutex<HashMap<u32, AgentFacts>> = Mutex::default();
        let limits = Limits {
            parallel: self.app.config.max_parallel_agents,
            agent_timeout: self.app.config.agent_timeout,
            deadline,
        };

        let execute = |step: u32, cancel| {
            let (by_step, outputs, facts) = (&by_step, outputs.clone(), &facts);
            async move {
                let (index, id) = by_step[&step];
                let agent = &plan.agents[index];
                let span = trace.span(format!("agent {step} {}", agent.role));
                // The results alone: who produced them is none of the worker's business.
                let inputs: Vec<String> = {
                    let outputs = outputs.lock().unwrap_or_else(|e| e.into_inner());
                    agent.wait_for_agent.iter().filter_map(|dependency| outputs.get(dependency).cloned()).collect()
                };
                let started = Instant::now();
                let result = self.worker(agent, id, &inputs, &span.trace, cancel).await;
                let mut entry = AgentFacts { duration_ms: started.elapsed().as_millis() as u64, ..Default::default() };
                let result = result.map(|(output, tools_used)| {
                    entry.tools_used = tools_used;
                    outputs.lock().unwrap_or_else(|e| e.into_inner()).insert(step, output.clone());
                    output
                });
                facts.lock().unwrap_or_else(|e| e.into_inner()).insert(step, entry);
                span.finish(if result.is_ok() { "ok" } else { "error" });
                result
            }
        };
        let changed = |step: u32,
                       from: super::scheduler::AgentStatus,
                       to: super::scheduler::AgentStatus,
                       ended: Option<super::scheduler::Ended>| {
            self.handle.agent_changed(step, to);
            let id = by_step[&step].1;
            let cause = ended.as_ref().and_then(|e| e.cause.as_ref()).map(|c| trace.redactor.text(c));
            trace.event(
                "agent.state",
                json!({ "step": step, "from": from.as_str(), "to": to.as_str(), "cause": cause }),
            );
            let output = ended.as_ref().and_then(|e| e.output.as_ref()).map(|o| trace.redactor.text(o));
            let store = self.app.store.clone();
            async move {
                // `start_run_agent` records the start, with the model.
                if ended.is_some()
                    && let Err(e) = store.finish_run_agent(id, to.as_str(), output.as_deref(), cause.as_deref()).await
                {
                    tracing::warn!(error = %e, "could not record the agent");
                }
            }
        };
        let done = schedule(&nodes, limits, self.cancel(), execute, changed).await;
        span.finish(if done.timed_out { "timeout" } else { "ok" });
        let facts = facts.into_inner().unwrap_or_else(|e| e.into_inner());
        (done, facts)
    }

    /// The summary in the persona's voice; may ask for client tools.
    pub(crate) async fn synthesise(&self, messages: Vec<Message>, failed: bool, complexity: &str) -> Result<Outcome> {
        self.status(RunStatus::Synthesizing).await;
        let span = self.trace.span("synthesis");
        let model = &self.settings.orchestrator;
        let mut call = ChatCall::new("", Purpose::Synthesis, messages);
        call.sampling = self.request.sampling.clone();
        call.response_format = self.request.response_format.clone();
        let client_tools = self.offer_client_tools(&mut call, model.instance.descriptor().capabilities.tool_calls);

        let events = &self.handle.events;
        // Keep the summary apart from the acknowledgement.
        let mut separate = !events.text().is_empty();
        let no_server_tools = McpToolset::default();
        let conversation = Loop {
            run: self,
            model,
            trace: &span.trace,
            run_agent_id: None,
            cancel: self.cancel().clone(),
            executor: &no_server_tools,
            client_tools,
            probe: None,
        };
        let result = conversation
            .run(call, |text| {
                if std::mem::take(&mut separate) {
                    events.push(RunEvent::Delta("\n\n".into()));
                }
                events.push(RunEvent::Delta(text.to_string()));
            })
            .await;
        span.finish(if result.is_ok() { "ok" } else { "error" });
        let outcome = result?;
        let tool_calls = outcome.completion.tool_calls;
        let suspend = (!tool_calls.is_empty()).then(|| Suspended {
            stage: Stage::Synthesis { completed_with_errors: failed },
            complexity: complexity.to_string(),
            messages: outcome.messages,
            tool_call_ids: tool_calls.iter().map(|c| c.id.clone()).collect(),
            usage: Default::default(),
        });
        Ok(Outcome {
            status: if failed { RunStatus::CompletedWithErrors } else { RunStatus::Completed },
            complexity: Some(complexity.to_string()),
            finish_reason: outcome.completion.finish_reason,
            tool_calls,
            suspend,
        })
    }

    pub(crate) async fn delegate(
        &self,
        plan: &Plan,
        ids: &[Uuid],
        memory: &[Snippet],
        deadline: Instant,
    ) -> Result<Outcome> {
        let (done, facts) = if plan.complexity == Complexity::Complex {
            self.status(RunStatus::Acknowledging).await;
            tokio::join!(self.acknowledge(plan), self.execute_agents(plan, ids, deadline)).1
        } else {
            self.status(RunStatus::Executing).await;
            self.execute_agents(plan, ids, deadline).await
        };
        if self.cancel().is_cancelled() {
            return Err(Error::Internal("cancelled".into()));
        }

        let mut aggregate = aggregate(&self.request.last_user_text(), plan, &done, &facts);
        let delivered: Vec<&str> = self.handle.events.delivered_media().iter().map(|m| m.kind.as_str()).collect();
        if !delivered.is_empty() {
            aggregate["media_shown_to_user"] = json!(delivered);
        }
        let redacted = self.trace.redactor.value(aggregate.clone());
        self.app.store.set_run_aggregate(self.run_id(), &redacted).await?;
        let failed = completed_with_errors(plan, &done);

        let mut system = prompts::synthesis(&self.agent, self.request.instructions.as_deref());
        if let Some(context) = context_block(memory) {
            system.push_str("\n\n");
            system.push_str(&context);
        }
        let mut messages = vec![Message::system(system)];
        messages.extend(self.request.history.iter().cloned());
        messages.push(Message::user(format!("Work results:\n```json\n{aggregate}\n```")));
        let synthesis = self.synthesise(messages, failed, plan.complexity.as_str());
        tokio::time::timeout(self.app.config.agent_timeout, synthesis)
            .await
            .map_err(|_| Error::Timeout("the summary did not finish in time".into()))?
    }
}
