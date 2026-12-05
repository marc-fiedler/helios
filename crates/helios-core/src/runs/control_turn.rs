//! A new message while a run works on the chat: the orchestrator model decides through its tool
//! choice whether it is a status question, a stop request or something else (docs §7).

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{Value, json};

use super::RunStatus;
use super::agent_loop::{Loop, LoopOutcome, ToolExecutor, ToolOutput};
use super::context::RunContext;
use super::events::RunEvent;
use super::execute::Outcome;
use super::manager::RunHandle;
use crate::error::Result;
use crate::orchestrator::builtin_tools::{CANCEL, STATUS, control_specs};
use crate::orchestrator::plan::extract_json;
use crate::orchestrator::prompts;
use crate::providers::{ChatCall, Message, ProviderError, Purpose};

/// Words that make a request to stop plausible. This is not how intent is detected (the model does
/// that); it only keeps a confused model from destroying work the user did not ask to stop.
const STOP_WORDS: &[&str] = &[
    "stop",
    "cancel",
    "abort",
    "halt",
    "quit",
    "end",
    "kill",
    "terminate",
    "never mind",
    "nevermind",
    "forget it",
    "no longer",
    "abbrech",
    "abbruch",
    "aufhör",
    "beende",
    "arrête",
    "arrêter",
    "annul",
    "cancela",
    "detén",
    "para",
    "ferma",
    "annulla",
];

/// The phrase must be the user's own words and sound like a request to stop.
pub(crate) fn plausible_stop(user_message: &str, phrase: &str) -> bool {
    let normal = |s: &str| s.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ");
    let (message, phrase) = (normal(user_message), normal(phrase));
    let phrase = phrase.trim_matches(['"', '\'', '.', '!']);
    if phrase.chars().count() < 3 || !message.contains(phrase) {
        return false;
    }
    let words: Vec<&str> = phrase.split(|c: char| !c.is_alphabetic()).collect();
    STOP_WORDS.iter().any(|stop| {
        // Short words must match whole words ("end" is not in "extend").
        if stop.len() <= 4 { words.contains(stop) } else { phrase.contains(stop) }
    })
}

#[derive(Default)]
struct Intent {
    stopped: bool,
    asked_status: bool,
}

struct ControlTools<'a> {
    run: &'a RunContext,
    target: &'a Arc<RunHandle>,
    intent: Mutex<Intent>,
}

impl ControlTools<'_> {
    fn snapshot(&self) -> Value {
        serde_json::to_value(self.target.snapshot()).unwrap_or(Value::Null)
    }
}

#[async_trait]
impl ToolExecutor for ControlTools<'_> {
    fn source(&self, name: &str) -> Option<&'static str> {
        (name == STATUS || name == CANCEL).then_some("builtin")
    }

    async fn execute(&self, name: &str, arguments: Value) -> ToolOutput {
        let intent = || self.intent.lock().unwrap_or_else(|e| e.into_inner());
        match name {
            STATUS => {
                intent().asked_status = true;
                ToolOutput::ok(self.snapshot().to_string())
            }
            CANCEL => {
                let phrase = arguments.get("confirm_phrase").and_then(Value::as_str).unwrap_or_default();
                let message = self.run.request.last_user_text();
                if !plausible_stop(&message, phrase) {
                    self.run.trace.decision(
                        "cancel_refused",
                        json!({ "run_id": self.target.run_id, "confirm_phrase": self.run.trace.content(phrase) }),
                    );
                    return ToolOutput::error(
                        "refused: the user's message does not ask to stop. If in doubt, ask them to say 'stop'.",
                    );
                }
                self.run.trace.event(
                    "run.cancelled",
                    json!({ "by": "chat", "user_fp": self.run.caller.user_fp, "run_id": self.target.run_id }),
                );
                // The stopped run's own trace must say why it ended.
                self.run
                    .app
                    .tracer
                    .run(self.target.run_id, self.run.chat.id, self.run.project.id, &self.run.caller.user_fp)
                    .event("run.cancelled", json!({ "by": "chat", "user_fp": self.run.caller.user_fp }));
                self.target.cancel.cancel();
                intent().stopped = true;
                ToolOutput::ok(json!({ "cancelled": true }).to_string())
            }
            other => ToolOutput::error(format!("there is no tool {other:?}")),
        }
    }
}

impl RunContext {
    pub(crate) async fn control_turn(&self, target: &Arc<RunHandle>) -> Result<Outcome> {
        self.status(RunStatus::ExecutingSimple).await;
        let tools = ControlTools { run: self, target, intent: Mutex::default() };
        let span = self.trace.span("control");
        let system = prompts::control(&self.agent, &tools.snapshot(), self.request.instructions.as_deref());
        let mut messages = vec![Message::system(system)];
        messages.extend(self.request.history.iter().cloned());
        let mut call = ChatCall::new("", Purpose::Control, messages);
        call.sampling = self.request.sampling.clone();
        let calls_functions = self.settings.orchestrator.instance.descriptor().capabilities.tool_calls;
        if calls_functions {
            call.tools = control_specs();
        }

        let events = &self.handle.events;
        let conversation = Loop {
            run: self,
            model: &self.settings.orchestrator,
            trace: &span.trace,
            run_agent_id: None,
            cancel: self.cancel().clone(),
            executor: &tools,
            client_tools: Vec::new(),
            probe: None,
        };
        let outcome = if calls_functions {
            conversation.run(call, |text| events.push(RunEvent::Delta(text.to_string()))).await
        } else {
            self.control_by_verdict(call, &conversation, &tools).await
        };
        let intent = {
            let intent = tools.intent.lock().unwrap_or_else(|e| e.into_inner());
            if intent.stopped {
                "stop"
            } else if intent.asked_status {
                "status"
            } else {
                "other"
            }
        };
        span.trace.event(
            "control.intent",
            json!({
                "intent": intent,
                "run_id": target.run_id,
                "user_message": span.trace.content(&self.request.last_user_text()),
            }),
        );
        span.finish(if outcome.is_ok() { "ok" } else { "error" });
        let outcome = outcome?;
        Ok(Outcome {
            status: RunStatus::Completed,
            complexity: None,
            finish_reason: outcome.completion.finish_reason,
            tool_calls: Vec::new(),
            suspend: None,
        })
    }
}

/// What a model without function calling answers in a control turn.
fn verdict_format() -> Value {
    json!({
        "type": "json_schema",
        "json_schema": { "name": "helios_control", "schema": {
            "type": "object",
            "additionalProperties": false,
            "required": ["intent", "confirm_phrase", "reply"],
            "properties": {
                "intent": { "type": "string", "enum": ["status", "stop", "other"] },
                "confirm_phrase": { "type": "string" },
                "reply": { "type": "string" }
            }
        }}
    })
}

impl RunContext {
    /// CLI providers cannot call `helios_cancel_run`: they state their verdict as JSON instead, and
    /// Helios applies it through the same checks.
    async fn control_by_verdict(
        &self,
        mut call: ChatCall,
        conversation: &Loop<'_>,
        tools: &ControlTools<'_>,
    ) -> Result<LoopOutcome, ProviderError> {
        call.messages[0] = Message::system(format!(
            "{}\n\nYou cannot call functions. Reply with one JSON object: \
             {{\"intent\": \"status\" | \"stop\" | \"other\", \"confirm_phrase\": the user's words asking to \
             stop (else empty), \"reply\": your answer to the user}}.",
            call.messages[0].plain_text()
        ));
        call.response_format = Some(verdict_format());
        let mut outcome = conversation.run(call, |_| ()).await?;
        let raw = outcome.completion.text.clone();
        let verdict = extract_json(&raw).unwrap_or(Value::Null);
        let mut reply = verdict["reply"].as_str().unwrap_or(raw.as_str()).to_string();
        match verdict["intent"].as_str() {
            Some("stop") => {
                let result = tools.execute(CANCEL, json!({ "confirm_phrase": verdict["confirm_phrase"] })).await;
                if result.is_error {
                    reply = "I have not stopped the task. If you want me to, please say \"stop\".".into();
                }
            }
            Some("status") => {
                tools.execute(STATUS, json!({})).await;
            }
            _ => {}
        }
        self.handle.events.push(RunEvent::Delta(reply.clone()));
        outcome.completion.text = reply;
        Ok(outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::plausible_stop;

    #[test]
    fn only_the_users_own_stop_words_cancel() {
        assert!(plausible_stop("Please stop that task", "stop that task"));
        assert!(plausible_stop("Cancel it!", "\"Cancel it\""));
        assert!(plausible_stop("bitte abbrechen", "abbrechen"));
        // Not the user's words.
        assert!(!plausible_stop("how far are you?", "stop"));
        // Quoted, but not a request to stop.
        assert!(!plausible_stop("how far are you?", "how far are you"));
        assert!(!plausible_stop("please extend the report", "extend the report"));
        assert!(!plausible_stop("ok", "ok"));
    }
}
