//! The planning protocol: an optional Gravity Skill, else the built-in text (docs §3).

use serde_json::json;

use super::plan;
use crate::runs::context::RunContext;

pub const BUILTIN: &str = include_str!("protocol.md");

/// The marker the built-in protocol starts with; also given to Skill-based protocols.
pub const MARKER: &str = "HELIOS PLANNING PROTOCOL";

impl RunContext {
    /// The protocol text for this run.
    async fn protocol_text(&self) -> String {
        if let Some(name) = &self.settings.protocol_skill {
            match self.app.catalog.get_skill(&self.caller, name).await {
                Ok(skill) if !skill.body.trim().is_empty() => {
                    self.trace.decision(
                        "protocol_loaded",
                        json!({ "source": format!("skill:{name}"), "version": skill.meta.version }),
                    );
                    self.trace.event(
                        "protocol.loaded",
                        json!({ "source": format!("skill:{name}"), "version": skill.meta.version }),
                    );
                    return if skill.body.contains(MARKER) {
                        skill.body
                    } else {
                        format!("# {MARKER}\n\n{}", skill.body)
                    };
                }
                Ok(_) => self.trace.decision("protocol_fallback", json!({ "skill": name, "reason": "empty body" })),
                Err(e) => self.trace.decision("protocol_fallback", json!({ "skill": name, "reason": e.to_string() })),
            }
        }
        self.trace.event("protocol.loaded", json!({ "source": "builtin", "version": crate::VERSION }));
        BUILTIN.to_string()
    }

    /// Protocol plus the plan's JSON Schema, which is always the code's own.
    pub async fn protocol(&self) -> String {
        format!(
            "{}\n\n## JSON Schema of the plan\n\n```json\n{}\n```",
            self.protocol_text().await.trim(),
            plan::json_schema()
        )
    }
}
