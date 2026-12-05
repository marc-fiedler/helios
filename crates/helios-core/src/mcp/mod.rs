//! MCP servers defined in Gravity: normalisation, secrets and the per-run client pool.

pub mod pool;
pub mod secrets;
pub mod spec;
pub mod toolset;

use serde_json::{Value, json};

use self::spec::McpServerSpec;
use crate::error::{Error, Result};
use crate::orchestrator::plan::ToolCheck;
use crate::runs::context::RunContext;

impl RunContext {
    /// The mountable server behind a Gravity MCP Tool, or why it cannot be mounted. Resolved
    /// secret values are handed to the redactor before anyone sees the spec.
    pub(crate) async fn mcp_spec(&self, name: &str) -> Result<Result<McpServerSpec, String>> {
        let tool = self.app.catalog.get_mcp_tool(&self.caller, name).await?;
        let spec = match spec::normalize(&tool.meta.name, &tool.body, self.app.config.mcp_allow_stdio) {
            Ok(spec) => spec,
            Err(reason) => return Ok(Err(reason)),
        };
        // The body chooses both the placeholder and the server it is sent to: a caller's own private
        // Tool must not be able to pull the operator's secrets (docs/spikes/S4-nebula.md).
        if tool.meta.visibility == "private" && tool.body.contains("${Nebula.") {
            return Ok(Err("private MCP Tools cannot use Helios's secrets".into()));
        }
        Ok(spec::resolve(spec, self.app.secret_resolver.as_ref()).await.map(|(spec, secrets)| {
            for secret in secrets {
                self.trace.redactor.add(&secret);
            }
            spec
        }))
    }

    pub(crate) async fn check_mcp_tool(&self, name: &str) -> ToolCheck {
        match self.mcp_spec(name).await {
            Ok(Ok(_)) => ToolCheck::Mountable,
            Ok(Err(reason)) => ToolCheck::NotMountable(reason),
            Err(Error::NotFound(_)) => ToolCheck::Missing,
            Err(e) => ToolCheck::NotMountable(e.to_string()),
        }
    }

    /// What the planner learns about one server. Never the raw body: it may reference secrets.
    pub(crate) async fn describe_mcp_tool(&self, name: &str) -> Result<Value> {
        let tool = self.app.catalog.get_mcp_tool(&self.caller, name).await?;
        let mut description = json!({ "name": tool.meta.name, "description": tool.meta.description });
        match self.mcp_spec(name).await? {
            Err(reason) => {
                description["mountable"] = json!(false);
                description["reason"] = json!(reason);
            }
            Ok(spec) => {
                description["mountable"] = json!(true);
                description["transport"] = json!(spec.transport_kind());
                match self.mcp.open(&spec).await {
                    Ok(server) => {
                        description["functions"] = server
                            .functions
                            .iter()
                            .map(|f| json!({ "name": f.name, "description": f.description }))
                            .collect();
                    }
                    Err(reason) => {
                        let reason = self.trace.redactor.text(&reason);
                        description["functions_unavailable"] = json!(format!("the server is not reachable: {reason}"));
                    }
                }
            }
        }
        Ok(description)
    }
}
