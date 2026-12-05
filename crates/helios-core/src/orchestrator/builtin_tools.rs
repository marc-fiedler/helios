//! Helios's own functions, offered to the orchestrator model (all prefixed `helios_`).

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::providers::ToolSpec;
use crate::runs::agent_loop::{ToolExecutor, ToolOutput};
use crate::runs::context::RunContext;

pub const DISCOVER: &str = "helios_discover_mcp_tools";
pub const GET: &str = "helios_get_mcp_tool";
pub const STATUS: &str = "helios_run_status";
pub const CANCEL: &str = "helios_cancel_run";

const DEFAULT_LIMIT: u64 = 10;

pub fn planning_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: DISCOVER.into(),
            description: "Find MCP servers (Gravity MCP Tools) by a partial match on name and description. \
                          Returns names and descriptions."
                .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "A short keyword, e.g. 'jira'. Empty lists all." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50 }
                },
                "required": ["query"]
            }),
        },
        ToolSpec {
            name: GET.into(),
            description: "Details of one MCP server: whether workers can use it and which functions it offers.".into(),
            parameters: json!({
                "type": "object",
                "properties": { "name": { "type": "string", "description": "Exact name from the discovery." } },
                "required": ["name"]
            }),
        },
    ]
}

/// The tools of a control turn.
pub fn control_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: STATUS.into(),
            description: "The live state of the running task and its agents.".into(),
            parameters: json!({ "type": "object", "properties": {} }),
        },
        ToolSpec {
            name: CANCEL.into(),
            description: "Stop the running task. Only when the user asks to stop or cancel it.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "confirm_phrase": {
                        "type": "string",
                        "description": "The words of the user's latest message that ask to stop, quoted exactly."
                    }
                },
                "required": ["confirm_phrase"]
            }),
        },
    ]
}

/// Executes the planner's tools with the requesting user's key.
pub struct PlanningTools<'a>(pub &'a RunContext);

#[async_trait]
impl ToolExecutor for PlanningTools<'_> {
    fn source(&self, name: &str) -> Option<&'static str> {
        (name == DISCOVER || name == GET).then_some("builtin")
    }

    async fn execute(&self, name: &str, arguments: Value) -> ToolOutput {
        let run = self.0;
        let text = |key: &str| arguments.get(key).and_then(Value::as_str).unwrap_or_default().trim().to_string();
        match name {
            DISCOVER => {
                let limit = arguments.get("limit").and_then(Value::as_u64).unwrap_or(DEFAULT_LIMIT).clamp(1, 50);
                match run.app.catalog.discover_mcp_tools(&run.caller, &text("query"), limit as usize).await {
                    Ok(found) => ToolOutput::ok(
                        Value::Array(
                            found
                                .into_iter()
                                .map(|m| json!({ "name": m.name, "description": m.description }))
                                .collect(),
                        )
                        .to_string(),
                    ),
                    Err(e) => ToolOutput::error(e.to_string()),
                }
            }
            GET => match run.describe_mcp_tool(&text("name")).await {
                Ok(description) => ToolOutput::ok(description.to_string()),
                Err(e) => ToolOutput::error(e.to_string()),
            },
            other => ToolOutput::error(format!("there is no tool {other:?}")),
        }
    }
}
