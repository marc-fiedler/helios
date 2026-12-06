//! Turning a run's events into the two OpenAI response forms.

use std::pin::Pin;
use std::sync::Arc;

use futures::{Stream, StreamExt};
use tokio::time::Instant;

use super::ChatStart;
use super::request::WaitMode;
use super::types::*;
use crate::Helios;
use crate::error::{Error, Result};
use crate::media::{Media, MediaKind};
use crate::providers::ToolCallRequest;
use crate::runs::RunEvent;
use crate::runs::events::RunSummary;

pub type ChunkStream = Pin<Box<dyn Stream<Item = Result<ChatCompletionChunk>> + Send>>;

impl ChatStart {
    pub fn completion_id(&self) -> String {
        format!("chatcmpl-{}", self.run_id)
    }
}

impl Helios {
    /// The streamed form. An `Err` item is terminal: surfaces report it and end the stream.
    pub fn chunk_stream(self: &Arc<Self>, start: ChatStart) -> ChunkStream {
        let chunks = Chunks { id: start.completion_id(), created: start.created, model: start.model.clone() };
        let mut events = start.events();
        let include_usage = start.request.include_usage;
        let (app, chat_id, run_id) = (self.clone(), start.chat_id, start.run_id);
        Box::pin(async_stream::stream! {
            yield Ok(chunks.role());
            while let Some(event) = events.next().await {
                match event {
                    RunEvent::Delta(text) => yield Ok(chunks.content(text)),
                    RunEvent::Media(media) => yield Ok(chunks.media(&media)),
                    RunEvent::ToolCalls(calls) => yield Ok(chunks.tool_calls(&calls)),
                    RunEvent::Finished(summary) => {
                        yield Ok(chunks.finish(summary.finish_reason.as_str()));
                        if include_usage {
                            yield Ok(chunks.usage(summary.usage.total().into()));
                        }
                        // Only reached while the client keeps reading.
                        app.mark_delivered(chat_id, run_id).await;
                    }
                    RunEvent::Failed(error) => yield Err(error),
                    RunEvent::Acknowledged(_) => {}
                }
            }
        })
    }

    /// The non-streamed form. SIMPLE runs are awaited; a COMPLEX run is awaited for at most
    /// `HELIOS_SYNC_WAIT_SECS` (`sync`) or only until its acknowledgement (`async`), and then
    /// reported as `running`.
    pub async fn completion(self: &Arc<Self>, start: ChatStart) -> Result<ChatCompletion> {
        let deadline = Instant::now() + self.config.sync_wait;
        let mut events = start.events();
        let mut text = String::new();
        let mut tool_calls: Vec<ToolCallRequest> = Vec::new();
        let mut media: Vec<Arc<Media>> = Vec::new();
        let mut acknowledged: Option<RunSummary> = None;
        loop {
            let next = match &acknowledged {
                None => events.next().await,
                Some(ack) => match tokio::time::timeout_at(deadline, events.next()).await {
                    Ok(next) => next,
                    Err(_) => {
                        let text = format!("{}{STILL_WORKING}", text.trim_end());
                        return Ok(completion_of(&start, text, &media, Vec::new(), ack.clone()));
                    }
                },
            };
            match next {
                Some(RunEvent::Delta(delta)) => text.push_str(&delta),
                Some(RunEvent::Media(file)) => media.push(file),
                Some(RunEvent::ToolCalls(calls)) => tool_calls = calls,
                Some(RunEvent::Failed(error)) => return Err(error),
                Some(RunEvent::Acknowledged(summary)) => {
                    if start.request.wait == WaitMode::Async {
                        return Ok(completion_of(&start, text, &media, Vec::new(), summary));
                    }
                    acknowledged = Some(summary);
                }
                Some(RunEvent::Finished(summary)) => {
                    self.mark_delivered(start.chat_id, start.run_id).await;
                    return Ok(completion_of(&start, text, &media, tool_calls, summary));
                }
                None => return Err(Error::Internal("the run ended without a result".into())),
            }
        }
    }
}

const STILL_WORKING: &str = "\n\n_The task is still running. Ask me for its status in this chat._";

pub(crate) fn completion_of(
    start: &ChatStart,
    text: String,
    media: &[Arc<Media>],
    tool_calls: Vec<ToolCallRequest>,
    summary: RunSummary,
) -> ChatCompletion {
    let content = (!text.is_empty() || tool_calls.is_empty()).then_some(text);
    ChatCompletion {
        id: start.completion_id(),
        object: "chat.completion",
        created: start.created,
        model: start.model.clone(),
        choices: vec![Choice {
            index: 0,
            message: ResponseMessage {
                role: "assistant",
                content,
                images: media_parts(media, MediaKind::Image),
                videos: media_parts(media, MediaKind::Video),
                audios: media_parts(media, MediaKind::Audio),
                tool_calls,
            },
            finish_reason: summary.finish_reason.as_str(),
        }],
        usage: summary.usage.total().into(),
        helios: HeliosInfo {
            chat_id: start.chat_id,
            run_id: start.run_id,
            project: start.project.clone(),
            project_id: start.project_id,
            complexity: summary.complexity,
            status: summary.status,
            usage_breakdown: summary.usage,
        },
    }
}
