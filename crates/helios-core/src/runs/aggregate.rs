//! The results of all agents as one JSON document for the synthesis (docs/ORCHESTRATOR.md §6.4).

use serde_json::{Value, json};

use super::scheduler::{AgentStatus, Schedule};
use crate::orchestrator::plan::Plan;

/// Longer outputs are cut for the synthesis; the full text stays in `run_agents.output`.
pub const OUTPUT_LIMIT: usize = 40_000;

#[derive(Debug, Clone, Default)]
pub struct AgentFacts {
    pub tools_used: Vec<String>,
    pub duration_ms: u64,
}

fn cut(text: &str) -> String {
    match text.char_indices().nth(OUTPUT_LIMIT) {
        Some((end, _)) => format!("{}\n… [truncated]", &text[..end]),
        None => text.to_string(),
    }
}

pub fn aggregate(
    request: &str,
    plan: &Plan,
    schedule: &Schedule,
    facts: &std::collections::HashMap<u32, AgentFacts>,
) -> Value {
    let results: Vec<Value> = plan
        .agents
        .iter()
        .map(|agent| {
            let ended = schedule.results.get(&agent.step);
            let facts = facts.get(&agent.step).cloned().unwrap_or_default();
            let mut result = json!({
                "step": agent.step,
                "role": agent.role,
                "status": ended.map_or("cancelled", |e| e.status.as_str()),
                "blocks_task_completion": agent.blocks_task_completion,
                "output": ended.and_then(|e| e.output.as_deref()).map(cut),
                "tools_used": facts.tools_used,
                "duration_ms": facts.duration_ms,
            });
            if let Some(cause) = ended.and_then(|e| e.cause.as_deref()) {
                result["error"] = json!(cause);
            }
            result
        })
        .collect();
    let incomplete = results.iter().any(|r| r["status"] != "succeeded");
    json!({
        "request": request,
        "plan": { "complexity": plan.complexity.as_str(), "confidence": plan.confidence, "reasoning": plan.reasoning },
        "results": results,
        "incomplete": incomplete,
    })
}

/// None of the agents whose result is the deliverable succeeded, or time ran out.
pub fn completed_with_errors(plan: &Plan, schedule: &Schedule) -> bool {
    let delivered = plan
        .agents
        .iter()
        .filter(|a| a.blocks_task_completion)
        .any(|a| schedule.results.get(&a.step).is_some_and(|e| e.status == AgentStatus::Succeeded));
    schedule.timed_out || !delivered
}
