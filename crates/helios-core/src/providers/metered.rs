//! Every model call goes through [`start`]: it measures time-to-first-token, latency, tokens and
//! throughput and writes the `llm_calls` row. Provider modules never record anything themselves.

use std::sync::Arc;
use std::time::Instant;

use chrono::{DateTime, Utc};
use futures::StreamExt;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::LlmProvider;
use super::types::*;
use crate::media::Media;
use crate::store::Store;
use crate::store::calls::LlmCallRow;

/// Who a call belongs to.
#[derive(Debug, Clone)]
pub struct CallContext {
    pub run_id: Option<Uuid>,
    pub run_agent_id: Option<Uuid>,
    pub provider_id: Uuid,
    /// Helios's model row, when the call uses a configured model.
    pub model_row_id: Option<Uuid>,
    pub provider_name: String,
}

/// What a finished (or failed) call measured; handed to the [`CallObserver`].
#[derive(Debug, Clone)]
pub struct CallOutcome {
    pub id: Uuid,
    pub text: String,
    pub tool_calls: Vec<ToolCallRequest>,
    pub usage: TokenUsage,
    pub finish_reason: Option<FinishReason>,
    pub ttft_ms: Option<u64>,
    pub latency_ms: u64,
    pub tokens_per_sec: Option<f32>,
    pub error: Option<String>,
}

/// The trace hook around a call.
pub trait CallObserver: Send + Sync {
    fn request(&self, _call_id: Uuid, _context: &CallContext, _call: &ChatCall) {}
    fn response(&self, _context: &CallContext, _outcome: &CallOutcome) {}
    fn external_tool(&self, _call_id: Uuid, _name: &str, _arguments: &serde_json::Value, _preview: &str, _error: bool) {
    }
}

pub struct NoObserver;
impl CallObserver for NoObserver {}

struct Recorder {
    store: Store,
    observer: Arc<dyn CallObserver>,
    context: CallContext,
    model: String,
    purpose: Purpose,
    started_at: DateTime<Utc>,
    started: Instant,
    outcome: CallOutcome,
    recorded: bool,
    cli_version: Option<String>,
}

impl Recorder {
    fn first_token(&mut self) {
        if self.outcome.ttft_ms.is_none() {
            self.outcome.ttft_ms = Some(self.started.elapsed().as_millis() as u64);
        }
    }

    /// Close the measurement and produce the row; `None` when already recorded.
    fn seal(&mut self, error: Option<(&'static str, String)>) -> Option<LlmCallRow> {
        if std::mem::replace(&mut self.recorded, true) {
            return None;
        }
        let o = &mut self.outcome;
        o.latency_ms = self.started.elapsed().as_millis() as u64;
        o.tokens_per_sec = tokens_per_sec(o.usage.completion_tokens, o.latency_ms, o.ttft_ms);
        o.error = error.as_ref().map(|(_, message)| message.clone());
        self.observer.response(&self.context, o);
        Some(LlmCallRow {
            id: o.id,
            run_id: self.context.run_id,
            run_agent_id: self.context.run_agent_id,
            provider_id: self.context.provider_id,
            model_id: self.context.model_row_id,
            provider_name: self.context.provider_name.clone(),
            model_name: self.model.clone(),
            purpose: self.purpose.as_str().to_string(),
            prompt_tokens: clamp(o.usage.prompt_tokens),
            completion_tokens: clamp(o.usage.completion_tokens),
            cached_tokens: clamp(o.usage.cached_tokens),
            ttft_ms: o.ttft_ms.map(clamp),
            latency_ms: clamp(o.latency_ms),
            tokens_per_sec: o.tokens_per_sec,
            status: error.as_ref().map_or("ok", |(status, _)| status).to_string(),
            error: o.error.clone(),
            started_at: self.started_at,
            cli_version: self.cli_version.clone(),
        })
    }

    async fn record(&mut self, error: Option<(&'static str, String)>) {
        if let Some(row) = self.seal(error)
            && let Err(e) = self.store.insert_llm_call(&row).await
        {
            tracing::warn!(error = %e, "could not record the model call");
        }
    }
}

impl Drop for Recorder {
    /// A stream dropped before it finished was abandoned (stop, timeout).
    fn drop(&mut self) {
        if let Some(row) = self.seal(Some(("cancelled", "the call was abandoned".into())))
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let store = self.store.clone();
            runtime.spawn(async move {
                if let Err(e) = store.insert_llm_call(&row).await {
                    tracing::warn!(error = %e, "could not record the model call");
                }
            });
        }
    }
}

fn clamp(n: u64) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

/// Shorter generation windows measure how the answer was delivered (one burst, a CLI printing its
/// finished message), not how fast it was generated, and yield rates in the thousands.
const MIN_GENERATING_MS: u64 = 250;

/// `completion_tokens / (latency − ttft)`; `None` when that cannot be measured.
fn tokens_per_sec(completion: u64, latency_ms: u64, ttft_ms: Option<u64>) -> Option<f32> {
    let generating = latency_ms.checked_sub(ttft_ms.unwrap_or(0))?;
    (completion > 0 && generating >= MIN_GENERATING_MS).then(|| completion as f32 * 1000.0 / generating as f32)
}

fn failure(error: &ProviderError) -> (&'static str, String) {
    let status = match error.kind {
        ProviderErrorKind::Cancelled => "cancelled",
        ProviderErrorKind::RateLimited => "rate_limited",
        _ => "error",
    };
    (status, error.message.clone())
}

/// Start a metered call. The returned stream records itself when it ends, fails or is dropped.
pub async fn start(
    store: Store,
    observer: Arc<dyn CallObserver>,
    provider: Arc<dyn LlmProvider>,
    context: CallContext,
    call: ChatCall,
    cancel: CancellationToken,
) -> Result<(Uuid, ChatStream), ProviderError> {
    let id = Uuid::now_v7();
    observer.request(id, &context, &call);
    let mut recorder = Recorder {
        store,
        observer,
        context,
        model: call.model.clone(),
        purpose: call.purpose,
        started_at: Utc::now(),
        started: Instant::now(),
        outcome: CallOutcome {
            id,
            text: String::new(),
            tool_calls: Vec::new(),
            usage: TokenUsage::default(),
            finish_reason: None,
            ttft_ms: None,
            latency_ms: 0,
            tokens_per_sec: None,
            error: None,
        },
        recorded: false,
        cli_version: None,
    };
    let mut inner = match provider.chat(call, cancel).await {
        Ok(stream) => stream,
        Err(e) => {
            recorder.record(Some(failure(&e))).await;
            return Err(e);
        }
    };
    let stream: ChatStream = Box::pin(async_stream::stream! {
        while let Some(item) = inner.next().await {
            match &item {
                Ok(ChatEvent::TextDelta(text)) => {
                    recorder.first_token();
                    recorder.outcome.text.push_str(text);
                }
                Ok(ChatEvent::Media(_)) => recorder.first_token(),
                Ok(ChatEvent::ToolCall(call)) => {
                    recorder.first_token();
                    recorder.outcome.tool_calls.push(call.clone());
                }
                Ok(ChatEvent::Usage(usage)) => recorder.outcome.usage = *usage,
                Ok(ChatEvent::CliVersion(version)) => recorder.cli_version = Some(version.clone()),
                Ok(ChatEvent::ExternalTool { name, arguments, result_preview, is_error }) => {
                    recorder.observer.external_tool(id, name, arguments, result_preview, *is_error);
                }
                Ok(ChatEvent::Quota(quota)) => {
                    if let Err(e) = recorder.store.insert_quota(recorder.context.provider_id, quota).await {
                        tracing::warn!(error = %e, "could not store the quota snapshot");
                    }
                }
                // Record before the consumer sees the end, so totals are complete for it.
                Ok(ChatEvent::Done { finish_reason }) => {
                    recorder.outcome.finish_reason = Some(*finish_reason);
                    recorder.record(None).await;
                }
                Err(e) => recorder.record(Some(failure(e))).await,
            }
            let failed = item.is_err();
            yield item;
            if failed {
                return;
            }
        }
        if !recorder.recorded {
            let e = ProviderError::protocol("the provider ended without a result");
            recorder.record(Some(failure(&e))).await;
            yield Err(e);
        }
    });
    Ok((id, stream))
}

/// A drained stream.
#[derive(Debug, Clone)]
pub struct Completion {
    pub text: String,
    pub media: Vec<Media>,
    pub tool_calls: Vec<ToolCallRequest>,
    pub usage: TokenUsage,
    pub finish_reason: FinishReason,
}

/// Drain a stream, handing every text delta to `on_text`.
pub async fn collect(mut stream: ChatStream, mut on_text: impl FnMut(&str)) -> Result<Completion, ProviderError> {
    let mut completion = Completion {
        text: String::new(),
        media: Vec::new(),
        tool_calls: Vec::new(),
        usage: TokenUsage::default(),
        finish_reason: FinishReason::Stop,
    };
    while let Some(event) = stream.next().await {
        match event? {
            ChatEvent::TextDelta(text) => {
                on_text(&text);
                completion.text.push_str(&text);
            }
            ChatEvent::Media(media) => completion.media.push(media),
            ChatEvent::ToolCall(call) => completion.tool_calls.push(call),
            ChatEvent::Usage(usage) => completion.usage = usage,
            ChatEvent::Done { finish_reason } => completion.finish_reason = finish_reason,
            ChatEvent::Quota(_) | ChatEvent::CliVersion(_) | ChatEvent::ExternalTool { .. } => {}
        }
    }
    Ok(completion)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn throughput_excludes_the_wait_for_the_first_token() {
        assert_eq!(tokens_per_sec(100, 3000, Some(1000)), Some(50.0));
        assert_eq!(tokens_per_sec(0, 3000, Some(1000)), None);
        assert_eq!(tokens_per_sec(10, 500, Some(500)), None);
        // Delivered in one burst: not a generation rate.
        assert_eq!(tokens_per_sec(143, 1, Some(0)), None);
    }
}
