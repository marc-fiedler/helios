//! A provider that answers from a script: tests decide per call what happens and can assert on
//! every received [`ChatCall`].

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::media::Media;

use crate::providers::{
    ChatCall, ChatEvent, ChatStream, DiscoveredModel, FinishReason, LlmProvider, ProviderError, ProviderFactory,
    ProviderKind, ProviderKindDescriptor, ProviderSettings, TokenUsage, ToolCallRequest, descriptor,
};

/// How one call unfolds.
#[derive(Debug, Clone, Default)]
pub struct Script {
    pub delay: Duration,
    pub text: Vec<String>,
    pub tool_calls: Vec<ToolCallRequest>,
    pub media: Vec<Media>,
    pub usage: TokenUsage,
    pub error: Option<ProviderError>,
    /// Never finish (until cancelled).
    pub hang: bool,
}

pub fn text(answer: impl Into<String>) -> Script {
    Script {
        text: vec![answer.into()],
        usage: TokenUsage { prompt_tokens: 10, completion_tokens: 5, cached_tokens: 0 },
        ..Default::default()
    }
}

pub fn tool_call(name: &str, arguments: serde_json::Value) -> Script {
    let id = format!("call_{}", uuid::Uuid::new_v4().simple());
    Script { tool_calls: vec![ToolCallRequest::new(id, name, arguments.to_string())], ..text("") }
}

pub fn failure(error: ProviderError) -> Script {
    Script { error: Some(error), ..Default::default() }
}

/// A SIMPLE plan with one agent.
pub fn simple_plan() -> serde_json::Value {
    serde_json::json!({
        "complexity": "SIMPLE", "confidence": "high", "reasoning": "One agent is enough.",
        "discovered_tools": [], "agent_count": 1,
        "agents": [{"step": 1, "role": "assistant", "wait_for_agent": [], "blocks_task_completion": true,
                    "solver_purpose": "text", "solver_complexity": "low",
                    "system_prompt": "Answer the user.", "allowed_tools": []}]
    })
}

/// A COMPLEX plan from `(step, wait_for_agent, blocks_task_completion)`; roles are `agent-<step>`.
pub fn complex_plan(agents: &[(u32, &[u32], bool)]) -> serde_json::Value {
    serde_json::json!({
        "complexity": "COMPLEX", "confidence": "medium", "reasoning": "Several pieces of work.",
        "discovered_tools": [], "agent_count": agents.len(),
        "agents": agents.iter().map(|(step, waits, blocks)| serde_json::json!({
            "step": step, "role": format!("agent-{step}"), "wait_for_agent": waits,
            "solver_purpose": "text", "solver_complexity": "medium",
            "blocks_task_completion": blocks, "system_prompt": format!("TASK-{step}"), "allowed_tools": []
        })).collect::<Vec<_>>()
    })
}

/// A provider that plans SIMPLE and hands every other call to `handler` (with the index among
/// those calls).
pub fn simple_orchestrator(
    handler: impl Fn(&ChatCall, usize) -> Script + Send + Sync + 'static,
) -> Arc<ScriptedProvider> {
    let answered = std::sync::atomic::AtomicUsize::new(0);
    ScriptedProvider::new(move |call, _| {
        if call.purpose == crate::providers::Purpose::Plan {
            text(simple_plan().to_string())
        } else {
            handler(call, answered.fetch_add(1, std::sync::atomic::Ordering::SeqCst))
        }
    })
}

type Handler = dyn Fn(&ChatCall, usize) -> Script + Send + Sync;

pub struct ScriptedProvider {
    handler: Box<Handler>,
    calls: Mutex<Vec<ChatCall>>,
}

impl ScriptedProvider {
    /// `handler` gets the call and its index (0-based, over all calls).
    pub fn new(handler: impl Fn(&ChatCall, usize) -> Script + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self { handler: Box::new(handler), calls: Mutex::default() })
    }

    pub fn calls(&self) -> Vec<ChatCall> {
        self.calls.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[async_trait]
impl LlmProvider for ScriptedProvider {
    fn descriptor(&self) -> &'static ProviderKindDescriptor {
        descriptor(ProviderKind::Huggingface)
    }

    async fn list_models(&self) -> Result<Vec<DiscoveredModel>, ProviderError> {
        Ok(Vec::new())
    }

    async fn chat(&self, call: ChatCall, cancel: CancellationToken) -> Result<ChatStream, ProviderError> {
        let index = {
            let mut calls = self.calls.lock().unwrap_or_else(|e| e.into_inner());
            calls.push(call.clone());
            calls.len() - 1
        };
        let script = (self.handler)(&call, index);
        if let Some(error) = script.error {
            return Err(error);
        }
        Ok(Box::pin(async_stream::try_stream! {
            tokio::select! {
                _ = cancel.cancelled() => Err(ProviderError::cancelled()),
                _ = tokio::time::sleep(script.delay) => Ok(()),
            }?;
            for piece in script.text.iter().filter(|p| !p.is_empty()) {
                yield ChatEvent::TextDelta(piece.clone());
            }
            if script.hang {
                cancel.cancelled().await;
                Err(ProviderError::cancelled())?;
            }
            for media in script.media {
                yield ChatEvent::Media(media);
            }
            let finish_reason =
                if script.tool_calls.is_empty() { FinishReason::Stop } else { FinishReason::ToolCalls };
            for tool in script.tool_calls {
                yield ChatEvent::ToolCall(tool);
            }
            yield ChatEvent::Usage(script.usage);
            yield ChatEvent::Done { finish_reason };
        }))
    }
}

/// Every configured provider is the scripted one.
pub struct ScriptedFactory(pub Arc<ScriptedProvider>);

impl ProviderFactory for ScriptedFactory {
    fn build(&self, _: &ProviderSettings) -> Arc<dyn LlmProvider> {
        self.0.clone()
    }
}
