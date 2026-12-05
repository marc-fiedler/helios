//! One agent's conversation with a model: call → tool calls → results → call, until it answers.
//! The planner and every worker use this loop.

use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::context::RunContext;
use crate::media::Media;
use crate::orchestrator::select::Probe;
use crate::orchestrator::settings::ResolvedModel;
use crate::providers::metered::Completion;
use crate::providers::{ChatCall, Message, ProviderError, ProviderErrorKind, Role, ToolCallRequest};
use crate::store::calls::NewToolCall;
use crate::trace::RunTrace;

const PREVIEW_CHARS: usize = 2_000;

#[derive(Debug, Clone)]
pub struct ToolOutput {
    /// What the model receives.
    pub content: String,
    pub is_error: bool,
    /// Files for the user.
    pub media: Vec<Media>,
    /// The untruncated result, when `content` was cut; the trace keeps it.
    pub full: Option<String>,
}

impl ToolOutput {
    pub fn ok(content: impl Into<String>) -> Self {
        Self { content: content.into(), is_error: false, media: Vec::new(), full: None }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self { is_error: true, ..Self::ok(json!({ "error": message.into() }).to_string()) }
    }
}

/// The tools Helios runs itself (built-ins and MCP functions).
#[async_trait]
pub trait ToolExecutor: Send + Sync {
    /// `builtin` or `mcp` when Helios executes this function.
    fn source(&self, name: &str) -> Option<&'static str>;
    async fn execute(&self, name: &str, arguments: Value) -> ToolOutput;
}

pub struct Loop<'a> {
    pub run: &'a RunContext,
    pub model: &'a ResolvedModel,
    pub trace: &'a RunTrace,
    pub run_agent_id: Option<Uuid>,
    pub cancel: CancellationToken,
    pub executor: &'a dyn ToolExecutor,
    /// Names the client executes: a call to one ends the loop.
    pub client_tools: Vec<String>,
    /// Watches a model that can still be replaced.
    pub probe: Option<Arc<Probe>>,
}

pub struct LoopOutcome {
    /// The last completion; its `tool_calls` are client tool calls only.
    pub completion: Completion,
    /// Names of the server-side tools that were used.
    pub tools_used: Vec<String>,
    /// The conversation, including the final assistant turn.
    pub messages: Vec<Message>,
}

impl Loop<'_> {
    /// Drive the conversation. `call` holds the first messages and the offered tools; `on_text`
    /// sees every text delta.
    pub async fn run(
        &self,
        mut call: ChatCall,
        mut on_text: impl FnMut(&str) + Send,
    ) -> Result<LoopOutcome, ProviderError> {
        let max_rounds = self.run.app.config.max_tool_rounds;
        let mut tools_used: Vec<String> = Vec::new();
        let mut round = 0;
        let mut wrote_text = false;
        loop {
            let mut first = true;
            let separate = wrote_text;
            let (call_id, mut completion) = self
                .run
                .call(
                    self.model,
                    call.clone(),
                    self.run_agent_id,
                    self.cancel.clone(),
                    self.trace,
                    self.probe.clone(),
                    |text| {
                        // Text of a new round must not stick to the previous one.
                        if std::mem::replace(&mut first, false) && separate {
                            on_text("\n\n");
                        }
                        wrote_text = true;
                        on_text(text);
                    },
                )
                .await?;
            if completion.tool_calls.is_empty() {
                return Ok(LoopOutcome { completion, tools_used, messages: call.messages });
            }
            let (client, server): (Vec<ToolCallRequest>, Vec<ToolCallRequest>) =
                completion.tool_calls.iter().cloned().partition(|c| self.client_tools.contains(&c.function.name));
            if server.is_empty() {
                completion.tool_calls = client;
                call.messages.push(Message {
                    role: Role::Assistant,
                    content: if completion.text.is_empty() {
                        Value::Null
                    } else {
                        Value::String(completion.text.clone())
                    },
                    tool_calls: completion.tool_calls.clone(),
                    tool_call_id: None,
                });
                return Ok(LoopOutcome { completion, tools_used, messages: call.messages });
            }
            if round > max_rounds {
                return Err(ProviderError::new(
                    ProviderErrorKind::Protocol,
                    format!("the model kept calling tools after {max_rounds} rounds"),
                ));
            }

            call.messages.push(Message {
                role: Role::Assistant,
                content: if completion.text.is_empty() { Value::Null } else { Value::String(completion.text) },
                tool_calls: completion.tool_calls.clone(),
                tool_call_id: None,
            });
            for request in &completion.tool_calls {
                let name = &request.function.name;
                let output = if self.client_tools.contains(name) {
                    ToolOutput::error("call this tool on its own, after your other tool calls have returned")
                } else if round >= max_rounds {
                    ToolOutput::error("the tool budget is used up: answer now with what you have")
                } else {
                    self.execute(call_id, request).await
                };
                if self.executor.source(name).is_some() && !tools_used.contains(name) {
                    tools_used.push(name.clone());
                }
                call.messages.push(Message::tool_result(&request.id, output.content));
            }
            round += 1;
            if round >= max_rounds {
                call.tool_choice = Some(json!("none"));
            }
            if self.cancel.is_cancelled() {
                return Err(ProviderError::cancelled());
            }
        }
    }

    /// Execute one server-side call and record it.
    async fn execute(&self, call_id: Uuid, request: &ToolCallRequest) -> ToolOutput {
        let name = request.function.name.as_str();
        let source = self.executor.source(name).unwrap_or("builtin");
        let arguments = request.arguments();
        let raw = &request.function.arguments;
        self.trace.event(
            "tool.called",
            json!({ "call_id": call_id, "source": source, "name": name, "arguments": self.trace.content(raw) }),
        );
        let started = Instant::now();
        let output = match arguments {
            Err(e) => ToolOutput::error(format!("the arguments are not valid JSON: {e}")),
            Ok(arguments) => tokio::select! {
                _ = self.cancel.cancelled() => ToolOutput::error("cancelled"),
                output = self.executor.execute(name, arguments) => output,
            },
        };
        let latency = started.elapsed().as_millis() as u64;
        for media in &output.media {
            self.run.show(media, self.trace).await;
        }
        self.trace.event(
            "tool.result",
            json!({
                "call_id": call_id, "source": source, "name": name, "ms": latency,
                "preview": self.trace.content(output.full.as_ref().unwrap_or(&output.content)), "error": output.is_error,
            }),
        );
        let preview: String = match self.trace.content(&output.content) {
            Value::String(s) => s.chars().take(PREVIEW_CHARS).collect(),
            other => other.to_string(),
        };
        let arguments = match self.trace.content(raw) {
            Value::String(s) => serde_json::from_str(&s).unwrap_or(Value::String(s)),
            other => other,
        };
        let record = NewToolCall {
            llm_call_id: Some(call_id),
            run_id: self.run.run_id(),
            run_agent_id: self.run_agent_id,
            source,
            name,
            arguments: &arguments,
            result_preview: Some(&preview),
            latency_ms: i32::try_from(latency).unwrap_or(i32::MAX),
            status: if output.is_error { "error" } else { "ok" },
        };
        if let Err(e) = self.run.app.store.insert_tool_call(&record).await {
            tracing::warn!(error = %e, "could not record the tool call");
        }
        output
    }
}
