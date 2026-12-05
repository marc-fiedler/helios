//! Traces: what happened in a run, in order (docs/OBSERVABILITY.md). "If it isn't in the trace, it
//! didn't happen."
//!
//! Events go through a bounded channel to a batch writer, so tracing never sits on the path of a
//! token stream. Every payload passes the run's redactor before it leaves this module.

use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use crate::config::TraceContent;
use crate::providers::ChatCall;
use crate::providers::metered::{CallContext, CallObserver, CallOutcome};
use crate::store::Store;
use crate::store::traces::NewEvent;

const BATCH: usize = 100;
const FLUSH_EVERY: Duration = Duration::from_millis(250);
const QUEUE: usize = 10_000;
const PREVIEW_CHARS: usize = 2_000;

enum Message {
    Event(Box<NewEvent>),
    Flush(oneshot::Sender<()>),
}

/// Handle to the batch writer.
#[derive(Clone)]
pub struct Tracer {
    sender: mpsc::Sender<Message>,
    content: TraceContent,
}

impl Tracer {
    pub fn start(store: Store, content: TraceContent) -> Self {
        let (sender, mut receiver) = mpsc::channel::<Message>(QUEUE);
        tokio::spawn(async move {
            let mut batch: Vec<NewEvent> = Vec::with_capacity(BATCH);
            let mut tick = tokio::time::interval(FLUSH_EVERY);
            loop {
                let mut flushed = None;
                let mut closed = false;
                tokio::select! {
                    message = receiver.recv() => match message {
                        Some(Message::Event(event)) => {
                            batch.push(*event);
                            if batch.len() < BATCH {
                                continue;
                            }
                        }
                        Some(Message::Flush(done)) => flushed = Some(done),
                        None => closed = true,
                    },
                    _ = tick.tick() => {}
                }
                if !batch.is_empty() {
                    if let Err(e) = store.insert_events(&batch).await {
                        tracing::warn!(error = %e, events = batch.len(), "could not write trace events");
                    }
                    batch.clear();
                }
                if let Some(done) = flushed {
                    let _ = done.send(());
                }
                if closed {
                    break;
                }
            }
        });
        Self { sender, content }
    }

    fn send(&self, event: NewEvent) {
        if self.sender.try_send(Message::Event(Box::new(event))).is_err() {
            tracing::warn!("trace queue is full; dropping an event");
        }
    }

    /// Wait until everything queued so far is written.
    pub async fn flush(&self) {
        let (done, written) = oneshot::channel();
        if self.sender.send(Message::Flush(done)).await.is_ok() {
            let _ = written.await;
        }
    }

    /// The trace of one run.
    pub fn run(&self, run_id: Uuid, chat_id: Uuid, project_id: Uuid, user_fp: &str) -> RunTrace {
        RunTrace {
            tracer: self.clone(),
            run_id,
            chat_id,
            project_id,
            user_fp: user_fp.into(),
            span_id: span_id(),
            parent_span_id: None,
            redactor: Redactor::default(),
        }
    }
}

fn span_id() -> String {
    Uuid::new_v4().simple().to_string()[..16].to_string()
}

/// Replaces the secret values a run knows with `«redacted»`.
#[derive(Clone, Default)]
pub struct Redactor {
    secrets: Arc<RwLock<Vec<String>>>,
}

impl Redactor {
    pub fn add(&self, secret: &str) {
        // Replacing very short values would mangle ordinary text.
        if secret.len() < 6 {
            return;
        }
        let mut secrets = self.secrets.write().unwrap_or_else(|e| e.into_inner());
        if !secrets.iter().any(|s| s == secret) {
            secrets.push(secret.to_string());
            // Longest first, so a secret containing another is replaced whole.
            secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
        }
    }

    pub fn text(&self, text: &str) -> String {
        let secrets = self.secrets.read().unwrap_or_else(|e| e.into_inner());
        secrets.iter().fold(text.to_string(), |text, secret| text.replace(secret.as_str(), "«redacted»"))
    }

    pub fn value(&self, value: Value) -> Value {
        match value {
            Value::String(s) => Value::String(self.text(&s)),
            Value::Array(items) => Value::Array(items.into_iter().map(|v| self.value(v)).collect()),
            Value::Object(map) => Value::Object(map.into_iter().map(|(k, v)| (self.text(&k), self.value(v))).collect()),
            other => other,
        }
    }
}

/// Apply the content policy to prompt, output or tool text.
pub fn apply_content_policy(policy: TraceContent, text: &str) -> Value {
    match policy {
        TraceContent::Full => Value::String(text.to_string()),
        TraceContent::Preview => Value::String(text.chars().take(PREVIEW_CHARS).collect()),
        TraceContent::None => json!({
            "length": text.chars().count(),
            "sha256": hex::encode(Sha256::digest(text.as_bytes())),
        }),
    }
}

/// The position in a run's span tree; cheap to clone.
#[derive(Clone)]
pub struct RunTrace {
    tracer: Tracer,
    pub run_id: Uuid,
    chat_id: Uuid,
    project_id: Uuid,
    user_fp: Arc<str>,
    span_id: String,
    parent_span_id: Option<String>,
    pub redactor: Redactor,
}

impl RunTrace {
    pub fn event(&self, kind: &str, payload: Value) {
        self.at(kind, payload, Utc::now());
    }

    fn at(&self, kind: &str, payload: Value, ts: DateTime<Utc>) {
        self.tracer.send(NewEvent {
            run_id: self.run_id,
            chat_id: self.chat_id,
            project_id: self.project_id,
            user_fp: self.user_fp.to_string(),
            span_id: self.span_id.clone(),
            parent_span_id: self.parent_span_id.clone(),
            kind: kind.to_string(),
            payload: self.redactor.value(payload),
            ts,
        });
    }

    /// Why something was done; shown next to what was done.
    pub fn decision(&self, kind: &str, payload: Value) {
        self.event(&format!("decision.{kind}"), payload);
    }

    /// Prompt / output / argument text under the content policy.
    pub fn content(&self, text: &str) -> Value {
        // Redact before cutting, so a preview cannot end in half a secret.
        apply_content_policy(self.tracer.content, &self.redactor.text(text))
    }

    /// Open a child span; it records itself when finished or dropped.
    pub fn span(&self, name: impl Into<String>) -> Span {
        let name = name.into();
        let mut trace = self.clone();
        trace.parent_span_id = Some(self.span_id.clone());
        trace.span_id = span_id();
        trace.event("span.started", json!({ "name": name }));
        Span { trace, name, started: Instant::now(), done: false }
    }
}

pub struct Span {
    pub trace: RunTrace,
    name: String,
    started: Instant,
    done: bool,
}

impl Span {
    fn close(&mut self, status: &str) {
        if !std::mem::replace(&mut self.done, true) {
            self.trace.event(
                "span.finished",
                json!({ "name": self.name, "status": status, "duration_ms": self.started.elapsed().as_millis() as u64 }),
            );
        }
    }

    pub fn finish(mut self, status: &str) {
        self.close(status);
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        self.close("abandoned");
    }
}

/// Records model calls as `llm.request` / `llm.response`.
impl CallObserver for RunTrace {
    fn request(&self, call_id: Uuid, context: &CallContext, call: &ChatCall) {
        let prompt = serde_json::to_string(&call.messages).unwrap_or_default();
        self.event(
            "llm.request",
            json!({
                "call_id": call_id,
                "provider": context.provider_name,
                "model": call.model,
                "purpose": call.purpose.as_str(),
                "message_count": call.messages.len(),
                "tools": call.tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
                "prompt": self.content(&prompt),
            }),
        );
    }

    fn response(&self, context: &CallContext, outcome: &CallOutcome) {
        let tool_calls: Vec<Value> = outcome
            .tool_calls
            .iter()
            .map(|c| json!({ "id": c.id, "name": c.function.name, "arguments": self.content(&c.function.arguments) }))
            .collect();
        self.event(
            "llm.response",
            json!({
                "call_id": outcome.id,
                "provider": context.provider_name,
                "text": self.content(&outcome.text),
                "tool_calls": tool_calls,
                "finish_reason": outcome.finish_reason.map(|f| f.as_str()),
                "prompt_tokens": outcome.usage.prompt_tokens,
                "completion_tokens": outcome.usage.completion_tokens,
                "ttft_ms": outcome.ttft_ms,
                "latency_ms": outcome.latency_ms,
                "tokens_per_sec": outcome.tokens_per_sec,
                "error": outcome.error,
            }),
        );
    }

    fn external_tool(&self, call_id: Uuid, name: &str, arguments: &Value, preview: &str, is_error: bool) {
        self.event(
            "tool.called",
            json!({ "call_id": call_id, "source": "mcp", "name": name, "arguments": self.content(&arguments.to_string()) }),
        );
        self.event(
            "tool.result",
            json!({ "call_id": call_id, "source": "mcp", "name": name, "preview": self.content(preview), "error": is_error }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redaction_reaches_nested_values_and_keys() {
        let r = Redactor::default();
        r.add("sk-123456");
        r.add("sk-123456-long");
        r.add("ab");
        let v = r.value(json!({"a": ["x sk-123456-long y", {"sk-123456": "ab"}], "n": 1}));
        assert_eq!(v, json!({"a": ["x «redacted» y", {"«redacted»": "ab"}], "n": 1}));
    }

    #[test]
    fn content_policy() {
        let long = "é".repeat(3000);
        assert_eq!(apply_content_policy(TraceContent::Full, &long), json!(long));
        let preview = apply_content_policy(TraceContent::Preview, &long);
        assert_eq!(preview.as_str().unwrap().chars().count(), 2000);
        let none = apply_content_policy(TraceContent::None, "abc");
        assert_eq!(none["length"], 3);
        assert_eq!(none["sha256"].as_str().unwrap().len(), 64);
    }
}
