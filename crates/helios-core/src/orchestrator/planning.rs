//! The planning call: tool rounds, structured output where possible, validation and repair.

use std::collections::HashMap;

use serde_json::json;

use super::builtin_tools::{PlanningTools, planning_specs};
use super::plan::{self, Limits, Plan};
use super::prompts;
use crate::error::{Error, Result};
use crate::memory::{Snippet, context_block};
use crate::providers::{ChatCall, Message, ProviderErrorKind, Purpose};
use crate::runs::agent_loop::Loop;
use crate::runs::context::RunContext;
use crate::trace::RunTrace;

impl RunContext {
    /// Validate a plan, asking Gravity about every discovered tool.
    async fn check_plan(&self, plan: &Plan) -> Vec<String> {
        let mut tools = HashMap::new();
        for tool in &plan.discovered_tools {
            tools.insert(tool.name.clone(), self.check_mcp_tool(&tool.name).await);
        }
        let client_tools: Vec<String> = self.request.tools.iter().map(|t| t.name.clone()).collect();
        plan::validate(
            plan,
            &Limits { max_agents: self.app.config.max_agents, tools: &tools, client_tools: &client_tools },
        )
    }

    fn planning_system(&self, protocol: &str, memory: &[Snippet]) -> String {
        let mut system = format!("{}\n\n{protocol}", self.settings.system_prompt.trim());
        system.push_str(&format!(
            "\n\n## This request\nThe user talks to the Agent \"{}\": {}",
            self.agent.meta.name, self.agent.meta.description
        ));
        if !self.request.tools.is_empty() {
            system.push_str(
                "\n\nThe client offers these tools of its own. Only your final answer can call them, workers cannot:\n",
            );
            for tool in &self.request.tools {
                system.push_str(&format!("- {} — {}\n", tool.name, tool.description));
            }
        }
        system = prompts::with_client_instructions(system, self.request.instructions.as_deref());
        if let Some(context) = context_block(memory) {
            system.push_str("\n\n");
            system.push_str(&context);
        }
        system
    }

    /// The MCP servers visible to the caller, for a planner that cannot discover them itself.
    async fn tool_catalog(&self) -> String {
        let found = match self.app.catalog.discover_mcp_tools(&self.caller, "", 50).await {
            Ok(found) => found,
            Err(e) => {
                self.trace.decision("tool_catalog_unavailable", json!({ "reason": e.to_string() }));
                Vec::new()
            }
        };
        let list: String = found.iter().map(|t| format!("- {} — {}\n", t.name, t.description)).collect();
        format!(
            "\n\n## Available MCP servers\nYou cannot call the discovery functions; choose from this list only.\n{}",
            if list.is_empty() { "(none)\n".to_string() } else { list }
        )
    }

    /// Produce a valid plan or fail the run.
    pub async fn plan(&self, memory: &[Snippet]) -> Result<Plan> {
        let span = self.trace.span("plan");
        let result = self.plan_in(&span.trace, memory).await;
        span.finish(if result.is_ok() { "ok" } else { "error" });
        result
    }

    async fn plan_in(&self, trace: &RunTrace, memory: &[Snippet]) -> Result<Plan> {
        let protocol = self.protocol().await;
        let model = &self.settings.orchestrator;
        // CLI providers cannot call Helios's functions: hand them the catalog up front.
        let calls_functions = model.instance.descriptor().capabilities.tool_calls;
        let mut system = self.planning_system(&protocol, memory);
        let known = self.app.store.known_topics(self.project.id, &self.caller.user_fp).await.unwrap_or_else(|e| {
            tracing::warn!(error = %e, "could not read the earlier topics");
            Vec::new()
        });
        system.push_str("\n\n");
        system.push_str(&prompts::topics(&known));
        system.push_str("\n\n");
        system.push_str(prompts::handover());
        if !calls_functions {
            system.push_str(&self.tool_catalog().await);
        }
        let mut messages = vec![Message::system(system)];
        messages.extend(self.request.history.iter().cloned());
        let mut call = ChatCall::new("", Purpose::Plan, messages);
        if calls_functions {
            call.tools = planning_specs();
        }
        if model.instance.descriptor().capabilities.json_schema_output {
            call.response_format = Some(plan::response_format());
        }
        let tools = PlanningTools(self);
        let conversation = Loop {
            run: self,
            model,
            trace,
            run_agent_id: None,
            cancel: self.cancel().clone(),
            executor: &tools,
            client_tools: Vec::new(),
            probe: None,
        };

        let repairs = self.app.config.plan_repair_attempts;
        let mut attempt = 0;
        loop {
            let outcome = match conversation.run(call.clone(), |_| ()).await {
                Ok(outcome) => outcome,
                // Several providers cannot combine a response schema with tools.
                Err(e) if e.kind == ProviderErrorKind::BadRequest && call.response_format.is_some() => {
                    trace.decision("structured_output_off", json!({ "reason": e.message }));
                    call.response_format = None;
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            let raw = outcome.completion.text;
            let (plan, errors) = match plan::parse(&raw) {
                Ok(plan) => {
                    let errors = self.check_plan(&plan).await;
                    (Some(plan), errors)
                }
                Err(errors) => (None, errors),
            };
            if let Some(plan) = plan.filter(|_| errors.is_empty()) {
                return Ok(plan);
            }
            trace.decision(
                "plan_invalid",
                json!({ "attempt": attempt + 1, "errors": errors, "raw": trace.content(&raw) }),
            );
            if attempt >= repairs {
                return Err(Error::InvalidPlan(errors.join("; ")));
            }
            attempt += 1;
            call.messages.push(Message::assistant(raw));
            call.messages.push(Message::user(prompts::repair(&errors)));
        }
    }
}
