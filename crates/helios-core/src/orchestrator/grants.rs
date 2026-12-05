//! Mounting the servers a plan granted to one agent — and only those.

use serde_json::json;

use super::plan::PlanAgent;
use super::settings::ResolvedModel;
use crate::error::{Error, Result};
use crate::mcp::spec::McpServerSpec;
use crate::mcp::toolset::McpToolset;
use crate::providers::ChatCall;
use crate::runs::context::RunContext;
use crate::trace::RunTrace;

impl RunContext {
    /// Give `call` the agent's tools: API providers get functions Helios executes through the
    /// returned toolset; CLI providers get the server definitions and run the loop themselves.
    ///
    /// A granted server that cannot be used fails the agent: it must not work without its data.
    pub(crate) async fn grant(
        &self,
        agent: &PlanAgent,
        model: &ResolvedModel,
        trace: &RunTrace,
        call: &mut ChatCall,
    ) -> Result<McpToolset> {
        let mut toolset = McpToolset::default();
        let runs_mcp = model.instance.descriptor().capabilities.runs_mcp_itself;
        // Names of client tools may appear in `allowed_tools`; they are not servers.
        let client = |name: &str| self.request.tools.iter().any(|t| t.name == name);
        for name in agent.allowed_tools.iter().filter(|n| !client(n)) {
            let rejected = |reason: String| {
                let reason = trace.redactor.text(&reason);
                trace.decision("tool_rejected", json!({ "step": agent.step, "tool": name, "reason": reason }));
                Error::Upstream(format!("MCP Tool {name:?} cannot be used: {reason}"))
            };
            let spec: McpServerSpec =
                self.mcp_spec(name).await?.map_err(|r| rejected(format!("not_mountable: {r}")))?;
            if runs_mcp {
                call.mcp_servers.push(spec);
            } else {
                let server = self.mcp.open(&spec).await.map_err(|r| rejected(format!("unreachable: {r}")))?;
                toolset.add(server);
            }
            trace.decision("tool_granted", json!({ "step": agent.step, "tool": name }));
        }
        call.tools.extend(toolset.specs());
        Ok(toolset)
    }
}
