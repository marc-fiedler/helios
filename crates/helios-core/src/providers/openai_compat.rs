//! Client for OpenAI-compatible `/chat/completions` endpoints (Hugging Face, Gemini).
//!
//! Calls always ask for a stream (that is how time-to-first-token is measured); a server that
//! answers with a plain JSON completion anyway is handled too.

use std::collections::BTreeMap;
use std::time::Duration;

use eventsource_stream::Eventsource;
use futures::StreamExt;
use reqwest::StatusCode;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::types::*;
use crate::config::Secret;

const RETRY_DELAY: Duration = Duration::from_millis(800);

#[derive(Clone)]
pub struct OpenAiCompat {
    http: reqwest::Client,
    /// Without trailing slash; `/chat/completions` is appended.
    base_url: String,
    api_key: Secret,
}

/// The HTTP client all providers share: bounded connect, bounded silence, unbounded total time.
pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(300))
        .build()
        .expect("static HTTP client configuration")
}

pub fn request_body(call: &ChatCall) -> Value {
    let mut body = Map::new();
    body.insert("model".into(), json!(call.model));
    // `developer` is not understood by most compatible servers.
    let messages: Vec<Value> = call
        .messages
        .iter()
        .map(|m| {
            let mut m = m.clone();
            if m.role == Role::Developer {
                m.role = Role::System;
            }
            serde_json::to_value(&m).unwrap_or(Value::Null)
        })
        .collect();
    body.insert("messages".into(), Value::Array(messages));
    body.insert("stream".into(), json!(true));
    body.insert("stream_options".into(), json!({ "include_usage": true }));
    if !call.tools.is_empty() {
        let tools: Vec<Value> = call.tools.iter().map(|t| json!({ "type": "function", "function": t })).collect();
        body.insert("tools".into(), Value::Array(tools));
        if let Some(choice) = &call.tool_choice {
            body.insert("tool_choice".into(), choice.clone());
        }
        if let Some(parallel) = call.parallel_tool_calls {
            body.insert("parallel_tool_calls".into(), json!(parallel));
        }
    }
    if let Some(format) = &call.response_format {
        body.insert("response_format".into(), format.clone());
    }
    if let Ok(Value::Object(sampling)) = serde_json::to_value(&call.sampling) {
        body.extend(sampling);
    }
    Value::Object(body)
}

/// Assembles streamed chunks into [`ChatEvent`]s.
#[derive(Default)]
pub struct Assembler {
    /// Tool call fragments by index.
    tools: BTreeMap<u64, (String, String, String)>,
    usage: Option<TokenUsage>,
    finish: Option<FinishReason>,
}

fn finish_reason(s: &str) -> FinishReason {
    match s {
        "length" | "max_tokens" => FinishReason::Length,
        "tool_calls" | "function_call" => FinishReason::ToolCalls,
        "content_filter" => FinishReason::ContentFilter,
        _ => FinishReason::Stop,
    }
}

fn usage_of(value: &Value) -> Option<TokenUsage> {
    let usage = value.get("usage").filter(|u| u.is_object())?;
    let n = |v: Option<&Value>| v.and_then(Value::as_u64).unwrap_or(0);
    Some(TokenUsage {
        prompt_tokens: n(usage.get("prompt_tokens")),
        completion_tokens: n(usage.get("completion_tokens")),
        cached_tokens: n(usage.pointer("/prompt_tokens_details/cached_tokens")),
    })
}

impl Assembler {
    /// Consume one chunk (or a whole non-streamed completion); returns the text to forward.
    pub fn push(&mut self, chunk: &Value) -> Result<Option<String>, ProviderError> {
        if let Some(error) = chunk.get("error").filter(|e| !e.is_null()) {
            let message = error.get("message").and_then(Value::as_str).unwrap_or("the provider reported an error");
            return Err(ProviderError::new(ProviderErrorKind::Server, message));
        }
        if let Some(usage) = usage_of(chunk) {
            self.usage = Some(usage);
        }
        let Some(choice) = chunk.pointer("/choices/0") else { return Ok(None) };
        if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
            self.finish = Some(finish_reason(reason));
        }
        let Some(delta) = choice.get("delta").or_else(|| choice.get("message")) else { return Ok(None) };
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for (position, call) in calls.iter().enumerate() {
                let id = call.get("id").and_then(Value::as_str).unwrap_or_default();
                // Servers that omit `index` send each call whole: tell them apart by their id.
                let index = call.get("index").and_then(Value::as_u64).unwrap_or_else(|| {
                    match self.tools.iter().find(|(_, t)| !id.is_empty() && t.0 == id) {
                        Some((i, _)) => *i,
                        None if id.is_empty() => position as u64,
                        None => self.tools.len() as u64,
                    }
                });
                let entry = self.tools.entry(index).or_default();
                if !id.is_empty() {
                    entry.0 = id.to_string();
                }
                if let Some(name) = call.pointer("/function/name").and_then(Value::as_str)
                    && !name.is_empty()
                {
                    entry.1 = name.to_string();
                }
                match call.pointer("/function/arguments") {
                    Some(Value::String(fragment)) => entry.2.push_str(fragment),
                    Some(object @ Value::Object(_)) => entry.2 = object.to_string(),
                    _ => {}
                }
            }
        }
        Ok(delta.get("content").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string))
    }

    /// The closing events. A stream that never named a finish reason was cut off.
    pub fn finish(self, saw_done: bool) -> Result<Vec<ChatEvent>, ProviderError> {
        if self.finish.is_none() && !saw_done {
            return Err(ProviderError::new(ProviderErrorKind::Server, "the response stream ended early"));
        }
        let mut events = Vec::new();
        let has_tools = !self.tools.is_empty();
        for (index, (id, name, arguments)) in self.tools {
            let id = if id.is_empty() { format!("call_{index}_{}", uuid::Uuid::new_v4().simple()) } else { id };
            events.push(ChatEvent::ToolCall(ToolCallRequest::new(id, name, arguments)));
        }
        if let Some(usage) = self.usage {
            events.push(ChatEvent::Usage(usage));
        }
        let mut reason = self.finish.unwrap_or(FinishReason::Stop);
        if has_tools && reason == FinishReason::Stop {
            reason = FinishReason::ToolCalls;
        }
        events.push(ChatEvent::Done { finish_reason: reason });
        Ok(events)
    }
}

impl OpenAiCompat {
    pub fn new(http: reqwest::Client, base_url: &str, api_key: Secret) -> Self {
        Self { http, base_url: base_url.trim_end_matches('/').to_string(), api_key }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Provider error text without anything secret in it.
    fn clean(&self, text: &str) -> String {
        let text = if self.api_key.is_empty() {
            text.to_string()
        } else {
            text.replace(self.api_key.expose(), "«redacted»")
        };
        text.chars().take(600).collect()
    }

    pub(crate) fn transport_error(&self, error: reqwest::Error) -> ProviderError {
        let kind = if error.is_connect() || error.is_timeout() {
            ProviderErrorKind::Connect
        } else {
            ProviderErrorKind::Protocol
        };
        ProviderError::new(kind, self.clean(&format!("request failed: {}", error.without_url())))
    }

    pub(crate) async fn status_error(&self, response: reqwest::Response) -> ProviderError {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        let detail = serde_json::from_str::<Value>(&body)
            .ok()
            .and_then(|v| {
                let v = v.as_array().and_then(|a| a.first()).cloned().unwrap_or(v);
                v.pointer("/error/message").or_else(|| v.get("error")).and_then(Value::as_str).map(str::to_string)
            })
            .unwrap_or(body);
        let kind = match status {
            StatusCode::UNAUTHORIZED => ProviderErrorKind::Auth,
            StatusCode::FORBIDDEN => ProviderErrorKind::Forbidden,
            StatusCode::NOT_FOUND => ProviderErrorKind::NotFound,
            // Hugging Face answers 402 when credits are used up.
            StatusCode::TOO_MANY_REQUESTS | StatusCode::PAYMENT_REQUIRED => ProviderErrorKind::RateLimited,
            s if s.is_server_error() => ProviderErrorKind::Server,
            _ => ProviderErrorKind::BadRequest,
        };
        ProviderError::new(kind, self.clean(&format!("HTTP {}: {detail}", status.as_u16())))
    }

    /// GET `url` with bearer auth and parse JSON.
    pub async fn get_json(&self, url: &str, header: Option<(&str, &str)>) -> Result<Value, ProviderError> {
        let mut request = self.http.get(url).timeout(Duration::from_secs(30));
        request = match header {
            Some((name, value)) => request.header(name, value),
            None => request.bearer_auth(self.api_key.expose()),
        };
        let response = request.send().await.map_err(|e| self.transport_error(e))?;
        if !response.status().is_success() {
            return Err(self.status_error(response).await);
        }
        response.json().await.map_err(|_| ProviderError::protocol("the provider did not answer with JSON"))
    }

    async fn send(&self, body: &Value) -> Result<reqwest::Response, ProviderError> {
        let mut request = self.http.post(format!("{}/chat/completions", self.base_url)).json(body);
        if !self.api_key.is_empty() {
            request = request.bearer_auth(self.api_key.expose());
        }
        let response = request.send().await.map_err(|e| self.transport_error(e))?;
        if response.status().is_success() { Ok(response) } else { Err(self.status_error(response).await) }
    }

    /// Send, retrying once on rate limits, server errors and connection failures.
    async fn send_with_retry(
        &self,
        body: &Value,
        cancel: &CancellationToken,
    ) -> Result<reqwest::Response, ProviderError> {
        let mut attempt = 0;
        loop {
            let result = tokio::select! {
                _ = cancel.cancelled() => return Err(ProviderError::cancelled()),
                result = self.send(body) => result,
            };
            match result {
                Err(e) if e.retryable() && attempt == 0 => {
                    attempt += 1;
                    tracing::debug!(error = %e, "retrying provider call");
                    tokio::select! {
                        _ = cancel.cancelled() => return Err(ProviderError::cancelled()),
                        _ = tokio::time::sleep(RETRY_DELAY) => {}
                    }
                }
                other => return other,
            }
        }
    }

    pub async fn chat(&self, call: &ChatCall, cancel: CancellationToken) -> Result<ChatStream, ProviderError> {
        let response = self.send_with_retry(&request_body(call), &cancel).await?;
        let is_json = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("application/json"));
        let client = self.clone();

        Ok(Box::pin(async_stream::try_stream! {
            let mut assembler = Assembler::default();
            let mut saw_done = false;
            if is_json {
                let completion: Value = tokio::select! {
                    _ = cancel.cancelled() => Err(ProviderError::cancelled()),
                    body = response.json::<Value>() => body.map_err(|e| client.transport_error(e)),
                }?;
                if let Some(text) = assembler.push(&completion)? {
                    yield ChatEvent::TextDelta(text);
                }
                saw_done = true;
            } else {
                let mut events = response.bytes_stream().eventsource();
                loop {
                    let next = tokio::select! {
                        _ = cancel.cancelled() => Err(ProviderError::cancelled()),
                        next = events.next() => Ok(next),
                    }?;
                    let Some(event) = next else { break };
                    let event = event.map_err(|e| {
                        ProviderError::new(ProviderErrorKind::Server, client.clean(&format!("stream failed: {e}")))
                    })?;
                    let data = event.data.trim();
                    if data == "[DONE]" {
                        saw_done = true;
                        break;
                    }
                    if data.is_empty() {
                        continue;
                    }
                    let chunk: Value = serde_json::from_str(data)
                        .map_err(|_| ProviderError::protocol("the provider sent an unreadable chunk"))?;
                    if let Some(text) = assembler.push(&chunk)? {
                        yield ChatEvent::TextDelta(text);
                    }
                }
            }
            for event in assembler.finish(saw_done)? {
                yield event;
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_call_fragments_are_assembled_across_chunks() {
        let mut a = Assembler::default();
        let chunks = [
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"search","arguments":"{\"q\":"}}]}}]}),
            json!({"choices":[{"delta":{"tool_calls":[{"index":1,"id":"c2","function":{"name":"get","arguments":""}}]}}]}),
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"x\"}"}}]}}]}),
            json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]}),
            json!({"choices":[],"usage":{"prompt_tokens":7,"completion_tokens":3}}),
        ];
        for c in &chunks {
            assert_eq!(a.push(c).unwrap(), None);
        }
        let events = a.finish(true).unwrap();
        assert_eq!(events[0], ChatEvent::ToolCall(ToolCallRequest::new("c1", "search", "{\"q\":\"x\"}")));
        assert_eq!(events[1], ChatEvent::ToolCall(ToolCallRequest::new("c2", "get", "")));
        assert_eq!(
            events[2],
            ChatEvent::Usage(TokenUsage { prompt_tokens: 7, completion_tokens: 3, cached_tokens: 0 })
        );
        assert_eq!(events[3], ChatEvent::Done { finish_reason: FinishReason::ToolCalls });
    }

    #[test]
    fn calls_without_index_stay_separate() {
        let mut a = Assembler::default();
        a.push(&json!({"choices":[{"delta":{"tool_calls":[{"id":"a","function":{"name":"x","arguments":"{}"}}]}}]}))
            .unwrap();
        a.push(&json!({"choices":[{"delta":{"tool_calls":[{"id":"b","function":{"name":"y","arguments":"{}"}}]},"finish_reason":"stop"}]})).unwrap();
        let events = a.finish(true).unwrap();
        assert_eq!(events.len(), 3);
        assert_eq!(events[2], ChatEvent::Done { finish_reason: FinishReason::ToolCalls });
    }

    #[test]
    fn a_cut_off_stream_and_in_band_errors_fail() {
        let mut a = Assembler::default();
        assert_eq!(a.push(&json!({"choices":[{"delta":{"content":"hel"}}]})).unwrap().as_deref(), Some("hel"));
        assert!(a.finish(false).is_err());
        assert!(Assembler::default().push(&json!({"error":{"message":"boom"}})).is_err());
    }

    #[test]
    fn request_body_maps_developer_to_system_and_includes_usage() {
        let mut call = ChatCall::new("m", Purpose::Test, vec![Message::text(Role::Developer, "d")]);
        call.sampling.temperature = Some(0.2);
        let body = request_body(&call);
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["stream_options"]["include_usage"], true);
        assert_eq!(body["temperature"], 0.2);
        assert!(body.get("tools").is_none());
        assert!(body.get("max_tokens").is_none());
    }
}
