//! The plan the orchestrator model emits, and the checks it must pass (docs/ORCHESTRATOR.md §4).
//!
//! The plan is validated here, in code: a prompt can improve plans but cannot weaken guarantees.
//! All errors are collected in one pass so a single repair round can fix everything.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::specialisation::{SolverComplexity, SolverPurpose};

const MAX_REASONING: usize = 600;
const MAX_TOPICS: usize = 3;
const MAX_TOPIC_CHARS: usize = 60;
const MAX_SYSTEM_PROMPT: usize = 20_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "UPPERCASE")]
pub enum Complexity {
    #[serde(alias = "simple")]
    Simple,
    #[serde(alias = "complex")]
    Complex,
}

impl Complexity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Simple => "SIMPLE",
            Self::Complex => "COMPLEX",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Confidence {
    High,
    Medium,
    Low,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DiscoveredTool {
    /// Exact Gravity MCP Tool name.
    pub name: String,
    #[serde(default)]
    pub purpose: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PlanAgent {
    /// Unique, 1..n.
    pub step: u32,
    /// Short slug shown in traces.
    pub role: String,
    /// Steps whose output this agent needs.
    #[serde(default, alias = "depends_on", alias = "waits_for_agents")]
    pub wait_for_agent: Vec<u32>,
    /// What this agent generates. Only a model designated for it may serve the agent.
    pub solver_purpose: SolverPurpose,
    /// How demanding this agent's task is. Only a model designated for exactly this level may serve it.
    pub solver_complexity: SolverComplexity,
    #[serde(default)]
    pub requires_uncensored: bool,
    /// At least one agent must be true.
    #[serde(default)]
    pub blocks_task_completion: bool,
    pub system_prompt: String,
    /// Names from `discovered_tools`.
    #[serde(default)]
    pub allowed_tools: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Plan {
    pub complexity: Complexity,
    pub confidence: Confidence,
    /// One or two sentences.
    pub reasoning: String,
    /// What the latest request is about: up to 3 short lower-case phrases. Conversation memory
    /// links turns that share one.
    #[serde(default)]
    pub topics: Vec<String>,
    #[serde(default)]
    pub discovered_tools: Vec<DiscoveredTool>,
    /// Must equal the length of `agents`.
    pub agent_count: u32,
    pub agents: Vec<PlanAgent>,
}

pub fn json_schema() -> Value {
    serde_json::to_value(schemars::schema_for!(Plan)).unwrap_or(Value::Null)
}

/// OpenAI `response_format` asking for a plan.
pub fn response_format() -> Value {
    serde_json::json!({
        "type": "json_schema",
        "json_schema": { "name": "helios_plan", "schema": json_schema() },
    })
}

/// The first top-level JSON object in a model's answer (bare, fenced or surrounded by prose).
pub fn extract_json(text: &str) -> Option<Value> {
    let bytes = text.as_bytes();
    let mut start = text.find('{')?;
    loop {
        let (mut depth, mut in_string, mut escaped) = (0usize, false, false);
        for (offset, &b) in bytes[start..].iter().enumerate() {
            if in_string {
                match b {
                    _ if escaped => escaped = false,
                    b'\\' => escaped = true,
                    b'"' => in_string = false,
                    _ => {}
                }
                continue;
            }
            match b {
                b'"' => in_string = true,
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        if let Ok(value) = serde_json::from_str(&text[start..=start + offset]) {
                            return Some(value);
                        }
                        break;
                    }
                }
                _ => {}
            }
        }
        start += 1 + text[start + 1..].find('{')?;
    }
}

/// Topics are matched by equality, so spelling noise is removed here. Never a validation error:
/// a plan is not worth repairing over its tags.
pub fn normalize_topics(topics: &[String]) -> Vec<String> {
    let mut clean: Vec<String> = Vec::new();
    for topic in topics {
        let topic = topic.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
        let topic: String = topic.trim_matches(|c: char| !c.is_alphanumeric()).chars().take(MAX_TOPIC_CHARS).collect();
        if !topic.is_empty() && !clean.contains(&topic) && clean.len() < MAX_TOPICS {
            clean.push(topic);
        }
    }
    clean
}

pub fn parse(text: &str) -> Result<Plan, Vec<String>> {
    let value = extract_json(text).ok_or_else(|| vec!["the answer contains no JSON object".to_string()])?;
    let mut plan: Plan =
        serde_json::from_value(value).map_err(|e| vec![format!("the JSON does not match the plan schema: {e}")])?;
    plan.topics = normalize_topics(&plan.topics);
    Ok(plan)
}

/// What is known about a discovered tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolCheck {
    Mountable,
    Missing,
    NotMountable(String),
}

pub struct Limits<'a> {
    pub max_agents: usize,
    /// One entry per `discovered_tools` name.
    pub tools: &'a HashMap<String, ToolCheck>,
    /// Client-side tools a plan may also name.
    pub client_tools: &'a [String],
}

/// Steps in dependency order, or the steps caught in a cycle (Kahn's algorithm). Unknown
/// references are ignored here; [`validate`] reports them separately.
pub fn topological_order(agents: &[PlanAgent]) -> Result<Vec<u32>, Vec<u32>> {
    let steps: BTreeSet<u32> = agents.iter().map(|a| a.step).collect();
    let mut waiting: BTreeMap<u32, BTreeSet<u32>> = agents
        .iter()
        .map(|a| {
            let deps = a.wait_for_agent.iter().copied().filter(|d| *d != a.step && steps.contains(d)).collect();
            (a.step, deps)
        })
        .collect();
    let mut order = Vec::with_capacity(waiting.len());
    while !waiting.is_empty() {
        let ready: Vec<u32> = waiting.iter().filter(|(_, deps)| deps.is_empty()).map(|(s, _)| *s).collect();
        if ready.is_empty() {
            return Err(waiting.into_keys().collect());
        }
        for step in &ready {
            waiting.remove(step);
        }
        for deps in waiting.values_mut() {
            deps.retain(|d| !ready.contains(d));
        }
        order.extend(ready);
    }
    Ok(order)
}

/// Every violated rule, in plain words the model can act on.
pub fn validate(plan: &Plan, limits: &Limits) -> Vec<String> {
    let mut errors = Vec::new();
    let n = plan.agents.len();
    if plan.agent_count as usize != n {
        errors.push(format!("agent_count is {} but agents has {n} entries", plan.agent_count));
    }
    if n == 0 || n > limits.max_agents {
        errors.push(format!("the plan needs 1 to {} agents, not {n}", limits.max_agents));
    }
    if plan.reasoning.chars().count() > MAX_REASONING {
        errors.push(format!("reasoning is longer than {MAX_REASONING} characters"));
    }

    let mut steps = BTreeSet::new();
    for agent in &plan.agents {
        if !steps.insert(agent.step) {
            errors.push(format!("step {} is used more than once", agent.step));
        }
    }
    if steps.iter().copied().ne(1..=steps.len() as u32) {
        errors.push("steps must be numbered 1..n without gaps".into());
    }

    let discovered: BTreeSet<&str> = plan.discovered_tools.iter().map(|t| t.name.as_str()).collect();
    if discovered.len() != plan.discovered_tools.len() {
        errors.push("discovered_tools lists a tool more than once".into());
    }
    for agent in &plan.agents {
        let step = agent.step;
        if agent.role.trim().is_empty() {
            errors.push(format!("step {step}: role is empty"));
        }
        let length = agent.system_prompt.chars().count();
        if agent.system_prompt.trim().is_empty() || length > MAX_SYSTEM_PROMPT {
            errors.push(format!("step {step}: system_prompt must have 1 to {MAX_SYSTEM_PROMPT} characters"));
        }
        for dependency in &agent.wait_for_agent {
            if *dependency == step {
                errors.push(format!("step {step} waits for itself"));
            } else if !plan.agents.iter().any(|a| a.step == *dependency) {
                errors.push(format!("step {step} waits for step {dependency}, which does not exist"));
            }
        }
        for tool in &agent.allowed_tools {
            if !discovered.contains(tool.as_str()) && !limits.client_tools.contains(tool) {
                errors.push(format!("step {step}: allowed tool {tool:?} is not listed in discovered_tools"));
            }
        }
    }
    if let Err(cycle) = topological_order(&plan.agents) {
        errors.push(format!("wait_for_agent forms a cycle involving steps {cycle:?}"));
    }
    for tool in &plan.discovered_tools {
        match limits.tools.get(&tool.name) {
            Some(ToolCheck::Mountable) => {}
            Some(ToolCheck::NotMountable(reason)) => {
                errors.push(format!("MCP Tool {:?} cannot be used: {reason}", tool.name))
            }
            Some(ToolCheck::Missing) | None => {
                errors.push(format!("MCP Tool {:?} does not exist in Gravity", tool.name))
            }
        }
    }
    if !plan.agents.iter().any(|a| a.blocks_task_completion) {
        errors.push("at least one agent needs blocks_task_completion = true".into());
    }
    if plan.complexity == Complexity::Simple && n != 1 {
        errors.push("a SIMPLE plan has exactly one agent".into());
    }
    errors
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn agent(step: u32, waits: &[u32]) -> Value {
        json!({"step": step, "role": "r", "wait_for_agent": waits, "system_prompt": "p",
               "solver_purpose": "text", "solver_complexity": "low",
               "blocks_task_completion": true, "allowed_tools": []})
    }

    fn plan(complexity: &str, agents: Vec<Value>) -> Value {
        json!({"complexity": complexity, "confidence": "high", "reasoning": "because",
               "discovered_tools": [], "agent_count": agents.len(), "agents": agents})
    }

    fn check(value: &Value) -> Vec<String> {
        let plan = parse(&value.to_string()).unwrap();
        let tools = HashMap::from([
            ("jira".to_string(), ToolCheck::Mountable),
            ("ghost".to_string(), ToolCheck::Missing),
            ("shell".to_string(), ToolCheck::NotMountable("stdio disabled".into())),
        ]);
        validate(&plan, &Limits { max_agents: 3, tools: &tools, client_tools: &["get_weather".into()] })
    }

    #[test]
    fn valid_simple_and_complex_plans_pass() {
        assert!(check(&plan("SIMPLE", vec![agent(1, &[])])).is_empty());
        let fan_in = plan("COMPLEX", vec![agent(1, &[]), agent(2, &[]), agent(3, &[1, 2])]);
        assert!(check(&fan_in).is_empty());
        let mut with_tools = plan("SIMPLE", vec![agent(1, &[])]);
        with_tools["discovered_tools"] = json!([{"name": "jira", "purpose": "read"}]);
        with_tools["agents"][0]["allowed_tools"] = json!(["jira", "get_weather"]);
        assert!(check(&with_tools).is_empty());
    }

    #[test]
    #[allow(clippy::type_complexity)]
    fn each_rule_fails_alone() {
        let base = || plan("COMPLEX", vec![agent(1, &[]), agent(2, &[1])]);
        let cases: Vec<(&str, Box<dyn Fn(&mut Value)>)> = vec![
            ("agent_count", Box::new(|p| p["agent_count"] = json!(5))),
            ("reasoning", Box::new(|p| p["reasoning"] = json!("x".repeat(601)))),
            ("without gaps", Box::new(|p| p["agents"][1]["step"] = json!(5))),
            ("waits for itself", Box::new(|p| p["agents"][1]["wait_for_agent"] = json!([2]))),
            ("does not exist", Box::new(|p| p["agents"][1]["wait_for_agent"] = json!([9]))),
            ("cycle", Box::new(|p| p["agents"][0]["wait_for_agent"] = json!([2]))),
            ("not listed", Box::new(|p| p["agents"][0]["allowed_tools"] = json!(["jira"]))),
            ("does not exist in Gravity", Box::new(|p| p["discovered_tools"] = json!([{"name": "ghost"}]))),
            ("stdio disabled", Box::new(|p| p["discovered_tools"] = json!([{"name": "shell"}]))),
            (
                "blocks_task_completion",
                Box::new(|p| {
                    p["agents"][0]["blocks_task_completion"] = json!(false);
                    p["agents"][1]["blocks_task_completion"] = json!(false);
                }),
            ),
            ("SIMPLE", Box::new(|p| p["complexity"] = json!("SIMPLE"))),
            ("system_prompt", Box::new(|p| p["agents"][0]["system_prompt"] = json!("  "))),
            ("role", Box::new(|p| p["agents"][0]["role"] = json!(""))),
        ];
        for (expected, break_it) in cases {
            let mut value = base();
            break_it(&mut value);
            let errors = check(&value);
            assert_eq!(errors.len(), 1, "{expected}: {errors:?}");
            assert!(errors[0].contains(expected), "{expected}: {errors:?}");
        }
        let too_many = plan("COMPLEX", (1..=4).map(|s| agent(s, &[])).collect());
        assert!(check(&too_many)[0].contains("1 to 3"));
    }

    #[test]
    fn every_agent_must_be_classified() {
        for field in ["solver_purpose", "solver_complexity"] {
            let mut value = plan("SIMPLE", vec![agent(1, &[])]);
            value["agents"][0].as_object_mut().unwrap().remove(field);
            let error = parse(&value.to_string()).unwrap_err().remove(0);
            assert!(error.contains(field), "{error}");
            value["agents"][0][field] = json!("extreme");
            assert!(parse(&value.to_string()).is_err(), "{field}");
        }
    }

    #[test]
    fn several_errors_are_reported_together() {
        let mut value = plan("SIMPLE", vec![agent(1, &[1]), agent(1, &[])]);
        value["agent_count"] = json!(7);
        let errors = check(&value);
        assert!(errors.len() >= 4, "{errors:?}");
    }

    #[test]
    fn aliases_for_dependencies() {
        for name in ["depends_on", "waits_for_agents", "wait_for_agent"] {
            let mut value = plan("COMPLEX", vec![agent(1, &[]), agent(2, &[])]);
            let second = value["agents"][1].as_object_mut().unwrap();
            second.remove("wait_for_agent");
            second.insert(name.into(), json!([1]));
            assert_eq!(parse(&value.to_string()).unwrap().agents[1].wait_for_agent, [1], "{name}");
        }
    }

    #[test]
    fn json_is_found_in_fences_and_prose() {
        let expected = json!({"a": "}{", "b": {"c": 1}});
        let raw = expected.to_string();
        for text in [raw.clone(), format!("```json\n{raw}\n```"), format!("Sure {{not json}}. Here: {raw} Done.")] {
            assert_eq!(extract_json(&text), Some(expected.clone()), "{text}");
        }
        assert_eq!(extract_json("no object"), None);
        assert_eq!(extract_json("{unclosed"), None);
        assert!(parse("{\"complexity\":\"SIMPLE\"}").unwrap_err()[0].contains("schema"));
    }

    #[test]
    fn topological_order_follows_dependencies() {
        let value = plan("COMPLEX", vec![agent(1, &[3]), agent(2, &[]), agent(3, &[2])]);
        assert_eq!(topological_order(&parse(&value.to_string()).unwrap().agents), Ok(vec![2, 3, 1]));
    }
}
