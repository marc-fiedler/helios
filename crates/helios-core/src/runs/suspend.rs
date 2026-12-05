//! Client-side tools (docs/CHAT_API.md §7): the user-facing call asks the client to run something,
//! the run waits in `awaiting_client_tool`, and a follow-up with the matching `tool` messages
//! resumes the conversation where it stopped.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::UsageBreakdown;
use super::context::RunContext;
use crate::chat::request::NormalizedRequest;
use crate::error::{Error, Result};
use crate::orchestrator::plan::PlanAgent;
use crate::providers::{ChatCall, Message, Role};

/// Which user-facing call is waiting.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum Stage {
    Simple {
        agent_id: Uuid,
        agent: Box<PlanAgent>,
        /// The model that asked for the tools; it continues if it is still available.
        #[serde(default)]
        model_id: Option<Uuid>,
    },
    Synthesis {
        completed_with_errors: bool,
    },
}

/// Everything needed to continue; stored in `runs.suspended`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Suspended {
    #[serde(flatten)]
    pub stage: Stage,
    pub complexity: String,
    /// The model conversation, ending with the assistant turn that asked for the tools.
    pub messages: Vec<Message>,
    pub tool_call_ids: Vec<String>,
    #[serde(default)]
    pub usage: UsageBreakdown,
}

/// The `tool` messages the request ends with.
pub fn trailing_tool_results(request: &NormalizedRequest) -> Vec<&Message> {
    let mut results: Vec<&Message> = request.history.iter().rev().take_while(|m| m.role == Role::Tool).collect();
    results.reverse();
    results
}

impl Suspended {
    /// Every pending call answered, and nothing else.
    pub fn check(&self, results: &[&Message]) -> Result<()> {
        let mut got: Vec<&str> = results.iter().filter_map(|m| m.tool_call_id.as_deref()).collect();
        let mut want: Vec<&str> = self.tool_call_ids.iter().map(String::as_str).collect();
        got.sort_unstable();
        want.sort_unstable();
        if got != want {
            return Err(Error::RunConflict(format!(
                "the run is waiting for the results of tool calls {want:?}, got {got:?}"
            )));
        }
        Ok(())
    }
}

impl RunContext {
    /// Whether a user-facing call of this request has client functions to offer.
    pub(crate) fn has_client_tools(&self) -> bool {
        !self.request.tools.is_empty() && self.request.tool_choice.as_ref().and_then(Value::as_str) != Some("none")
    }

    /// Offer the client's tools to a user-facing call, when the model can ask for functions.
    pub(crate) fn offer_client_tools(&self, call: &mut ChatCall, supported: bool) -> Vec<String> {
        let choice = self.request.tool_choice.as_ref();
        if !self.has_client_tools() {
            return Vec::new();
        }
        if !supported {
            self.trace.decision(
                "client_tools_unsupported",
                json!({ "reason": "this provider kind cannot ask for client functions" }),
            );
            return Vec::new();
        }
        call.tools.extend(self.request.tools.iter().cloned());
        call.tool_choice = choice.cloned();
        call.parallel_tool_calls = self.request.parallel_tool_calls;
        self.request.tools.iter().map(|t| t.name.clone()).collect()
    }

    /// The stored conversation plus the client's results.
    pub(crate) fn resumed_messages(&self, suspended: &Suspended) -> Vec<Message> {
        let mut messages = suspended.messages.clone();
        messages.extend(trailing_tool_results(&self.request).into_iter().cloned());
        messages
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exactly_the_pending_calls_must_be_answered() {
        let suspended = Suspended {
            stage: Stage::Synthesis { completed_with_errors: false },
            complexity: "COMPLEX".into(),
            messages: vec![],
            tool_call_ids: vec!["a".into(), "b".into()],
            usage: Default::default(),
        };
        let (a, b, c) =
            (Message::tool_result("a", "1"), Message::tool_result("b", "2"), Message::tool_result("c", "3"));
        suspended.check(&[&b, &a]).unwrap();
        for wrong in [vec![&a], vec![&a, &b, &c], vec![&a, &c], vec![]] {
            assert!(matches!(suspended.check(&wrong), Err(Error::RunConflict(_))));
        }
        let json = serde_json::to_value(&suspended).unwrap();
        assert_eq!(json["stage"], "synthesis");
        serde_json::from_value::<Suspended>(json).unwrap();
    }
}
