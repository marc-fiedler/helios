//! The event stream of a run. The log keeps every event, so a subscriber that is slow or joins
//! late misses nothing.

use std::pin::Pin;
use std::sync::{Arc, Mutex};

use futures::Stream;
use tokio::sync::watch;

use super::{RunStatus, UsageBreakdown};
use crate::error::Error;
use crate::providers::{FinishReason, ToolCallRequest};

#[derive(Debug, Clone)]
pub enum RunEvent {
    /// Text of the user-facing answer.
    Delta(String),
    /// A COMPLEX run told the user it is working; the answer so far is the acknowledgement.
    Acknowledged(RunSummary),
    /// Client-side tools the answer asks for.
    ToolCalls(Vec<ToolCallRequest>),
    Finished(RunSummary),
    Failed(Error),
}

#[derive(Debug, Clone)]
pub struct RunSummary {
    pub status: RunStatus,
    pub complexity: Option<String>,
    pub finish_reason: FinishReason,
    pub usage: UsageBreakdown,
}

impl RunEvent {
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Finished(_) | Self::Failed(_))
    }
}

pub type RunStream = Pin<Box<dyn Stream<Item = RunEvent> + Send>>;

pub struct EventLog {
    events: Mutex<Vec<RunEvent>>,
    length: watch::Sender<usize>,
}

impl Default for EventLog {
    fn default() -> Self {
        Self { events: Mutex::new(Vec::new()), length: watch::Sender::new(0) }
    }
}

impl EventLog {
    fn events(&self) -> std::sync::MutexGuard<'_, Vec<RunEvent>> {
        self.events.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Append an event; nothing follows a terminal one.
    pub fn push(&self, event: RunEvent) {
        let length = {
            let mut events = self.events();
            if events.last().is_some_and(RunEvent::is_terminal) {
                return;
            }
            events.push(event);
            events.len()
        };
        self.length.send_replace(length);
    }

    /// Text of the answer so far.
    pub fn text(&self) -> String {
        self.events()
            .iter()
            .filter_map(|e| match e {
                RunEvent::Delta(text) => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    /// Every event from the start, ending after the terminal one.
    pub fn subscribe(self: &Arc<Self>) -> RunStream {
        let log = self.clone();
        let mut length = self.length.subscribe();
        Box::pin(async_stream::stream! {
            let mut next = 0;
            loop {
                let event = log.events().get(next).cloned();
                match event {
                    Some(event) => {
                        next += 1;
                        let last = event.is_terminal();
                        yield event;
                        if last {
                            break;
                        }
                    }
                    None => {
                        if length.wait_for(|len| *len > next).await.is_err() {
                            break;
                        }
                    }
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use futures::StreamExt;

    use super::*;

    #[tokio::test]
    async fn late_subscribers_see_everything_and_nothing_follows_the_end() {
        let log = Arc::new(EventLog::default());
        log.push(RunEvent::Delta("a".into()));
        let early = log.subscribe();
        log.push(RunEvent::Delta("b".into()));
        log.push(RunEvent::Failed(Error::Timeout("t".into())));
        log.push(RunEvent::Delta("ignored".into()));
        for stream in [early, log.subscribe()] {
            let events: Vec<_> = stream.collect().await;
            assert_eq!(events.len(), 3);
            assert!(events[2].is_terminal());
        }
        assert_eq!(log.text(), "ab");
    }
}
