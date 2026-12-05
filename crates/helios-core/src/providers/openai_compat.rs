//! Client for OpenAI-compatible `/chat/completions` endpoints (Hugging Face, Gemini).
//!
//! Calls always ask for a stream (that is how time-to-first-token is measured); a server that
//! answers with a plain JSON completion anyway is handled too.

use std::collections::BTreeMap;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use eventsource_stream::Eventsource;
use futures::StreamExt;
use reqwest::StatusCode;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::types::*;
use crate::config::Secret;
use crate::media::{self, Media, MediaKind};

const RETRY_DELAY: Duration = Duration::from_millis(800);
/// Retries of an HTTP 503 where [`OpenAiCompat::waking_up`] applies; the n-th waits n steps.
const WAKE_UP_RETRIES: u32 = 5;
/// A bound on memory; what may reach the client is limited by `HELIOS_MAX_MEDIA_MB`.
const MAX_STREAMED_AUDIO: usize = 128 * 1024 * 1024;

#[derive(Clone)]
pub struct OpenAiCompat {
    http: reqwest::Client,
    /// Without trailing slash; `/chat/completions` is appended.
    base_url: String,
    api_key: Secret,
    /// Set when an HTTP 503 means "still starting": how much longer each retry waits.
    wake_up_step: Option<Duration>,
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
    media: Vec<Media>,
    /// A streamed audio answer, decoded fragment by fragment.
    audio: Vec<u8>,
    audio_format: Option<String>,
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
        // Some servers repeat the whole message at the end of a stream.
        for media in Media::from_message(delta) {
            if !self.media.contains(&media) {
                self.media.push(media);
            }
        }
        let mut transcript = None;
        if let Some(audio) = delta.get("audio") {
            if let Some(format) = audio.get("format").and_then(Value::as_str) {
                self.audio_format = Some(format.to_string());
            }
            if let Some(data) = audio.get("data").and_then(Value::as_str) {
                let bytes = STANDARD.decode(data).map_err(|_| ProviderError::protocol("unreadable audio data"))?;
                if self.audio.len() + bytes.len() > MAX_STREAMED_AUDIO {
                    return Err(ProviderError::protocol("the audio answer is too large"));
                }
                self.audio.extend(bytes);
            }
            transcript = audio.get("transcript").and_then(Value::as_str);
        }
        let content = match delta.get("content") {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Array(parts)) => parts.iter().filter_map(|p| p.get("text").and_then(Value::as_str)).collect(),
            // An audio answer's words stand in for the text it does not have.
            _ => transcript.unwrap_or_default().to_string(),
        };
        Ok(Some(content).filter(|s| !s.is_empty()))
    }

    /// The closing events. A stream that never named a finish reason was cut off.
    pub fn finish(self, saw_done: bool) -> Result<Vec<ChatEvent>, ProviderError> {
        if self.finish.is_none() && !saw_done {
            return Err(ProviderError::new(ProviderErrorKind::Server, "the response stream ended early"));
        }
        let mut events: Vec<ChatEvent> = self.media.into_iter().map(ChatEvent::Media).collect();
        events.extend(media::streamed_audio(self.audio, self.audio_format.as_deref()).map(ChatEvent::Media));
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
        Self { http, base_url: base_url.trim_end_matches('/').to_string(), api_key, wake_up_step: None }
    }

    /// Treat HTTP 503 from the endpoint as "waking up": retry [`WAKE_UP_RETRIES`] times, waiting
    /// `step`, then `2 × step` and so on, and only then report an error.
    pub fn waking_up(mut self, step: Duration) -> Self {
        self.wake_up_step = Some(step);
        self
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
        // Only the endpoint itself wakes up; other hosts (the Hub's billing API) do not.
        let wake_up_step = self.wake_up_step.filter(|_| url.starts_with(&self.base_url));
        let response = self.execute(request, wake_up_step, false, &CancellationToken::new()).await?;
        response.json().await.map_err(|_| ProviderError::protocol("the provider did not answer with JSON"))
    }

    /// Send until success or until the retries are used up. A 503 follows the wake-up schedule
    /// when `wake_up_step` is set; with `retry_once`, any other transient failure (rate limit,
    /// server error, no connection) gets one more try.
    async fn execute(
        &self,
        request: reqwest::RequestBuilder,
        wake_up_step: Option<Duration>,
        mut retry_once: bool,
        cancel: &CancellationToken,
    ) -> Result<reqwest::Response, ProviderError> {
        let mut wake_ups = 0;
        let mut waited = Duration::ZERO;
        loop {
            let attempt =
                request.try_clone().ok_or_else(|| ProviderError::protocol("the request cannot be repeated"))?;
            let result = tokio::select! {
                _ = cancel.cancelled() => return Err(ProviderError::cancelled()),
                result = attempt.send() => result,
            };
            let delay = match result {
                Ok(response) if response.status().is_success() => return Ok(response),
                Ok(response) => match wake_up_step.filter(|_| response.status() == StatusCode::SERVICE_UNAVAILABLE) {
                    Some(step) if wake_ups < WAKE_UP_RETRIES => {
                        wake_ups += 1;
                        let delay = step * wake_ups;
                        tracing::info!(retry = wake_ups, ?delay, "endpoint answered 503, probably waking up; waiting");
                        delay
                    }
                    Some(_) => {
                        let last = self.status_error(response).await;
                        return Err(ProviderError::new(
                            last.kind,
                            format!(
                                "the endpoint is still unavailable after {WAKE_UP_RETRIES} retries over {} seconds; \
                                 it may not have finished waking up, or it is down. Try again in a few minutes \
                                 and check the endpoint's status if it persists. Last answer: {}",
                                waited.as_secs(),
                                last.message
                            ),
                        ));
                    }
                    None => {
                        let error = self.status_error(response).await;
                        if !std::mem::take(&mut retry_once) || !error.retryable() {
                            return Err(error);
                        }
                        tracing::debug!(%error, "retrying provider call");
                        RETRY_DELAY
                    }
                },
                Err(e) => {
                    let error = self.transport_error(e);
                    if !std::mem::take(&mut retry_once) || !error.retryable() {
                        return Err(error);
                    }
                    tracing::debug!(%error, "retrying provider call");
                    RETRY_DELAY
                }
            };
            tokio::select! {
                _ = cancel.cancelled() => return Err(ProviderError::cancelled()),
                _ = tokio::time::sleep(delay) => waited += delay,
            }
        }
    }

    /// Text to picture over `/images/generations`. The prompt is all that is sent: a picture model
    /// reads everything it gets as a description of the picture.
    pub async fn generate_image(
        &self,
        call: &ChatCall,
        cancel: CancellationToken,
    ) -> Result<ChatStream, ProviderError> {
        let prompt = call.messages.iter().rev().find(|m| m.role == Role::User).map(Message::plain_text);
        let body = json!({
            "model": call.model,
            "prompt": prompt.unwrap_or_default(),
            "response_format": "b64_json",
        });
        let mut request = self.http.post(format!("{}/images/generations", self.base_url)).json(&body);
        if !self.api_key.is_empty() {
            request = request.bearer_auth(self.api_key.expose());
        }
        let response = self.execute(request, self.wake_up_step, true, &cancel).await?;
        let answer: Value = tokio::select! {
            _ = cancel.cancelled() => return Err(ProviderError::cancelled()),
            body = response.json::<Value>() => body.map_err(|_| {
                ProviderError::protocol("the provider did not answer the picture request with JSON")
            })?,
        };
        let pictures: Vec<Media> = answer
            .get("data")
            .and_then(Value::as_array)
            .map(|data| data.iter().filter_map(|entry| Media::from_part(entry, Some(MediaKind::Image))).collect())
            .unwrap_or_default();
        if pictures.is_empty() {
            return Err(ProviderError::protocol("the provider returned no picture"));
        }
        let mut events: Vec<Result<ChatEvent, ProviderError>> =
            pictures.into_iter().map(|p| Ok(ChatEvent::Media(p))).collect();
        events.push(Ok(ChatEvent::Done { finish_reason: FinishReason::Stop }));
        Ok(Box::pin(futures::stream::iter(events)))
    }

    pub async fn chat(&self, call: &ChatCall, cancel: CancellationToken) -> Result<ChatStream, ProviderError> {
        let mut request = self.http.post(format!("{}/chat/completions", self.base_url)).json(&request_body(call));
        if !self.api_key.is_empty() {
            request = request.bearer_auth(self.api_key.expose());
        }
        let response = self.execute(request, self.wake_up_step, true, &cancel).await?;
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
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    /// A server answering 503 to the first `unavailable` requests, then an empty JSON completion.
    async fn sleepy_server(unavailable: u32) -> (String, Arc<AtomicU32>) {
        use axum::response::IntoResponse;

        let hits = Arc::new(AtomicU32::new(0));
        let counter = hits.clone();
        let router = axum::Router::new().fallback(move || {
            let hit = counter.fetch_add(1, Ordering::SeqCst);
            async move {
                if hit < unavailable {
                    (axum::http::StatusCode::SERVICE_UNAVAILABLE, "Service Unavailable").into_response()
                } else {
                    axum::Json(json!({"choices":[{"message":{"content":"awake"},"finish_reason":"stop"}]}))
                        .into_response()
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        (url, hits)
    }

    fn client(url: &str) -> OpenAiCompat {
        OpenAiCompat::new(http_client(), url, Secret::new(String::new()))
    }

    fn hello() -> ChatCall {
        ChatCall::new("m", Purpose::Test, vec![Message::user("hi")])
    }

    #[tokio::test]
    async fn a_waking_endpoint_is_waited_for_without_an_error() {
        let (url, hits) = sleepy_server(WAKE_UP_RETRIES).await;
        let client = client(&url).waking_up(Duration::from_millis(2));
        let started = std::time::Instant::now();
        let mut stream = client.chat(&hello(), CancellationToken::new()).await.unwrap();
        assert_eq!(stream.next().await.unwrap().unwrap(), ChatEvent::TextDelta("awake".into()));
        assert_eq!(hits.load(Ordering::SeqCst), 6);
        // 1 + 2 + 3 + 4 + 5 steps.
        assert!(started.elapsed() >= Duration::from_millis(30));
    }

    #[tokio::test]
    async fn an_endpoint_that_stays_unavailable_fails_clearly() {
        let (url, hits) = sleepy_server(u32::MAX).await;
        let client = client(&url).waking_up(Duration::from_millis(1));
        let error = client.chat(&hello(), CancellationToken::new()).await.err().unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 6);
        assert_eq!(error.kind, ProviderErrorKind::Server);
        assert!(error.message.contains("still unavailable after 5 retries"), "{error}");
        assert!(error.message.contains("HTTP 503"), "{error}");
        // The model list waits the same way.
        assert!(client.get_json(&format!("{url}/models"), None).await.is_err());
        assert_eq!(hits.load(Ordering::SeqCst), 12);
    }

    #[tokio::test]
    async fn without_wake_up_a_503_is_retried_once_and_waiting_can_be_cancelled() {
        let (url, hits) = sleepy_server(u32::MAX).await;
        assert!(client(&url).chat(&hello(), CancellationToken::new()).await.is_err());
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            stop.cancel();
        });
        let waiting = client(&url).waking_up(Duration::from_secs(10));
        let error = waiting.chat(&hello(), cancel).await.err().unwrap();
        assert_eq!(error.kind, ProviderErrorKind::Cancelled);
        assert_eq!(hits.load(Ordering::SeqCst), 3);
    }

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
    fn media_is_collected_once_and_audio_fragments_are_joined() {
        let mut a = Assembler::default();
        let picture = json!({"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}});
        let first = json!({"choices":[{"delta":{"content":[{"type":"text","text":"Here."}, picture]}}]});
        assert_eq!(a.push(&first).unwrap().as_deref(), Some("Here."));
        assert_eq!(a.push(&json!({"choices":[{"delta":{"images":[picture]}}]})).unwrap(), None);
        let audio = |data: &str| json!({"choices":[{"delta":{"audio":{"data": data, "transcript": "hi"}}}]});
        assert_eq!(a.push(&audio("AAA=")).unwrap().as_deref(), Some("hi"));
        a.push(&audio("AAA=")).unwrap();
        let events = a.finish(true).unwrap();
        let media: Vec<&Media> =
            events.iter().filter_map(|e| if let ChatEvent::Media(m) = e { Some(m) } else { None }).collect();
        assert_eq!(media.len(), 2, "{media:?}");
        assert!(media[1].url.starts_with("data:audio/wav;base64,"));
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

    #[tokio::test]
    async fn a_picture_request_is_model_prompt_and_format_only() {
        let seen: Arc<std::sync::Mutex<Option<Value>>> = Arc::default();
        let body = seen.clone();
        let router = axum::Router::new().route(
            "/v1/images/generations",
            axum::routing::post(move |axum::Json(request): axum::Json<Value>| async move {
                *body.lock().unwrap() = Some(request);
                axum::Json(json!({"created": 1, "data": [{"b64_json": "iVBORw0KGgo="}]}))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await });

        let client = OpenAiCompat::new(http_client(), &url, Secret::new(String::new()));
        let mut call = ChatCall::new("qwen-image", Purpose::Worker, vec![Message::user("Astronaut riding a horse")]);
        call.generate_image = true;
        let mut stream = client.generate_image(&call, CancellationToken::new()).await.unwrap();

        let ChatEvent::Media(picture) = stream.next().await.unwrap().unwrap() else { panic!("expected a picture") };
        assert_eq!(picture.url, "data:image/png;base64,iVBORw0KGgo=");
        assert_eq!(
            seen.lock().unwrap().take().unwrap(),
            json!({"model": "qwen-image", "prompt": "Astronaut riding a horse", "response_format": "b64_json"})
        );
    }
}
