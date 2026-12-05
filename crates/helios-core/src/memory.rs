//! Chat memory in Singularity (docs/INTEGRATIONS.md §3).
//!
//! Writing: [`MemoryWriter`] pushes the full visible transcript of a chat after a turn, debounced
//! per chat and retried while Singularity is unavailable. Reading: earlier conversations of the same
//! user in the project become context snippets. Neither ever fails a chat.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use helios_proto::singularity::v1 as pb;
use pb::singularity_service_client::SingularityServiceClient;
use serde_json::json;
use tonic::Code;
use tonic::transport::{Channel, Endpoint};
use uuid::Uuid;

use crate::Helios;
use crate::error::{Error, Result};
use crate::providers::content_text;
use crate::runs::context::RunContext;
use crate::store::chats::MessageRow;
use crate::trace::RunTrace;

const MAX_MESSAGE: usize = 32 * 1024 * 1024;
const SEARCH_TIMEOUT: Duration = Duration::from_secs(10);
const INGEST_TIMEOUT: Duration = Duration::from_secs(120);
const SNIPPET_CHARS: usize = 1_500;
const TOOL_NOTE_CHARS: usize = 2_000;

#[derive(Debug, Clone, PartialEq)]
pub struct Turn {
    pub speaker: String,
    pub content: String,
    pub timestamp: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct Dialog {
    pub collection: String,
    pub dialog_id: String,
    pub title: String,
    pub turns: Vec<Turn>,
    pub labels: Vec<String>,
    pub external_id: String,
}

#[derive(Debug, Clone)]
pub struct IngestReport {
    /// `created`, `updated` or `unchanged`.
    pub status: &'static str,
    pub chunks: u32,
}

#[derive(Debug, Clone)]
pub struct MemoryQuery {
    pub collection: String,
    pub query: String,
    pub labels: Vec<String>,
    pub limit: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MemoryHit {
    pub title: String,
    pub text: String,
    /// `dialog:<chat id>`.
    pub source_key: String,
    pub score: f32,
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct MemoryError {
    /// Worth retrying later.
    pub transient: bool,
    pub message: String,
}

#[async_trait]
pub trait Memory: Send + Sync {
    /// Add or replace one conversation.
    async fn ingest_dialog(&self, dialog: &Dialog) -> Result<IngestReport, MemoryError>;
    async fn search(&self, query: &MemoryQuery) -> Result<Vec<MemoryHit>, MemoryError>;
    async fn reachable(&self) -> bool;
}

pub struct GrpcMemory {
    endpoint: Endpoint,
    channel: Channel,
}

impl GrpcMemory {
    /// Connects lazily: Helios starts even while Singularity is down.
    pub fn new(url: &str) -> Result<Self> {
        let endpoint = Endpoint::from_shared(url.to_string())
            .map_err(|_| Error::Config(format!("HELIOS_SINGULARITY_GRPC_URL is not a valid URL: {url}")))?
            .connect_timeout(Duration::from_secs(3));
        let channel = endpoint.connect_lazy();
        Ok(Self { endpoint, channel })
    }

    fn client(&self) -> SingularityServiceClient<Channel> {
        SingularityServiceClient::new(self.channel.clone())
            .max_decoding_message_size(MAX_MESSAGE)
            .max_encoding_message_size(MAX_MESSAGE)
    }
}

fn memory_error(status: tonic::Status) -> MemoryError {
    MemoryError {
        transient: matches!(status.code(), Code::Unavailable | Code::DeadlineExceeded | Code::ResourceExhausted),
        message: format!("Singularity: {:?}: {}", status.code(), status.message()),
    }
}

#[async_trait]
impl Memory for GrpcMemory {
    async fn ingest_dialog(&self, dialog: &Dialog) -> Result<IngestReport, MemoryError> {
        let turns = dialog
            .turns
            .iter()
            .map(|t| pb::DialogTurn {
                speaker: t.speaker.clone(),
                content: t.content.clone(),
                timestamp: Some(prost_types::Timestamp { seconds: t.timestamp.timestamp(), nanos: 0 }),
            })
            .collect();
        let mut request = tonic::Request::new(pb::IngestDialogRequest {
            project_id: dialog.collection.clone(),
            dialog_id: dialog.dialog_id.clone(),
            turns,
            title: Some(dialog.title.clone()),
            labels: dialog.labels.clone(),
            external_id: Some(dialog.external_id.clone()),
            force: false,
        });
        request.set_timeout(INGEST_TIMEOUT);
        let response = self.client().ingest_dialog(request).await.map_err(memory_error)?.into_inner();
        let status = match response.status() {
            pb::IngestStatus::Created => "created",
            pb::IngestStatus::Updated => "updated",
            _ => "unchanged",
        };
        Ok(IngestReport { status, chunks: response.chunks })
    }

    async fn search(&self, query: &MemoryQuery) -> Result<Vec<MemoryHit>, MemoryError> {
        let mut request = tonic::Request::new(pb::SearchRequest {
            query: query.query.clone(),
            projects: vec![query.collection.clone()],
            kinds: vec![pb::DocumentKind::Dialog as i32],
            labels: query.labels.clone(),
            limit: query.limit.min(50),
            include_related: Some(false),
            ..Default::default()
        });
        request.set_timeout(SEARCH_TIMEOUT);
        match self.client().search(request).await {
            Ok(response) => Ok(response
                .into_inner()
                .hits
                .into_iter()
                .map(|h| MemoryHit { title: h.title, text: h.text, source_key: h.source_key, score: h.score })
                .collect()),
            // The project has no conversations yet.
            Err(status) if status.code() == Code::NotFound => Ok(Vec::new()),
            Err(status) => Err(memory_error(status)),
        }
    }

    async fn reachable(&self) -> bool {
        tokio::time::timeout(Duration::from_secs(2), self.endpoint.connect()).await.is_ok_and(|r| r.is_ok())
    }
}

fn slug(name: &str) -> String {
    let mut slug = String::new();
    for c in name.to_lowercase().chars() {
        if c.is_alphanumeric() {
            slug.push(c);
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
    }
    slug.trim_end_matches('-').to_string()
}

fn short(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    }
}

/// The visible transcript: what the user saw, tool traffic as short notes.
pub fn transcript(messages: &[MessageRow], agent_name: &str) -> Vec<Turn> {
    messages
        .iter()
        .filter_map(|m| {
            let mut content = content_text(&m.content.0).trim().to_string();
            let speaker = match m.role.as_str() {
                "user" => "user".to_string(),
                "assistant" => agent_name.to_string(),
                "tool" => {
                    content = format!("_Tool result:_ {}", short(&content, TOOL_NOTE_CHARS));
                    "tool".to_string()
                }
                _ => return None,
            };
            let calls = m.tool_calls.as_ref().and_then(|c| c.0.as_array().cloned()).unwrap_or_default();
            for call in calls {
                let name = call.pointer("/function/name").and_then(|v| v.as_str()).unwrap_or("tool");
                let arguments = call.pointer("/function/arguments").and_then(|v| v.as_str()).unwrap_or("");
                if !content.is_empty() {
                    content.push('\n');
                }
                content.push_str(&format!("_Called tool `{name}`: {}_", short(arguments, 300)));
            }
            (!content.is_empty()).then_some(Turn { speaker, content, timestamp: m.created_at })
        })
        .collect()
}

pub fn dialog_labels(agent_name: &str, user_fp: &str) -> Vec<String> {
    vec!["helios".into(), format!("agent:{}", slug(agent_name)), format!("user:{user_fp}")]
}

/// "Earlier in this project" for a prompt; `None` without snippets.
pub fn context_block(snippets: &[Snippet]) -> Option<String> {
    if snippets.is_empty() {
        return None;
    }
    let mut block = String::from(
        "## Earlier in this project\nExcerpts of previous conversations with this user. Use them only when relevant.\n",
    );
    for s in snippets {
        let date = s.date.map(|d| format!(" ({})", d.format("%Y-%m-%d"))).unwrap_or_default();
        block.push_str(&format!("\n### {}{date}\n{}\n", s.title, short(s.text.trim(), SNIPPET_CHARS)));
    }
    Some(block)
}

#[derive(Debug, Clone)]
pub struct Snippet {
    pub title: String,
    pub text: String,
    pub date: Option<DateTime<Utc>>,
}

/// Retries after a transient ingest failure.
#[derive(Debug, Clone)]
pub struct Timing {
    pub debounce: Duration,
    pub retries: Vec<Duration>,
}

impl Default for Timing {
    fn default() -> Self {
        let secs = Duration::from_secs;
        Self { debounce: secs(2), retries: vec![secs(1), secs(5), secs(30), secs(120)] }
    }
}

pub type IngestJob = Arc<dyn Fn(Uuid) -> BoxFuture<'static, Result<IngestReport, MemoryError>> + Send + Sync>;

struct Pending {
    /// Bumped by every change; a task is done when it ingested the latest.
    generation: u64,
    trace: Option<RunTrace>,
}

/// Debounces and retries transcript uploads, one task per chat.
#[derive(Clone)]
pub struct MemoryWriter {
    pending: Arc<Mutex<HashMap<Uuid, Pending>>>,
    timing: Arc<Timing>,
}

impl MemoryWriter {
    pub fn new(timing: Timing) -> Self {
        Self { pending: Arc::default(), timing: Arc::new(timing) }
    }

    fn pending(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, Pending>> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Chats still waiting to be uploaded.
    pub fn backlog(&self) -> usize {
        self.pending().len()
    }

    /// The transcript of `chat_id` changed.
    pub fn changed(&self, chat_id: Uuid, trace: Option<RunTrace>, job: IngestJob) {
        {
            let mut pending = self.pending();
            if let Some(entry) = pending.get_mut(&chat_id) {
                entry.generation += 1;
                entry.trace = trace.or(entry.trace.take());
                return;
            }
            pending.insert(chat_id, Pending { generation: 1, trace });
        }
        let writer = self.clone();
        tokio::spawn(async move { writer.run(chat_id, job).await });
    }

    fn generation(&self, chat_id: Uuid) -> u64 {
        self.pending().get(&chat_id).map_or(0, |p| p.generation)
    }

    async fn run(&self, chat_id: Uuid, job: IngestJob) {
        loop {
            // Wait until the chat has been quiet for the debounce time.
            let mut seen = self.generation(chat_id);
            loop {
                tokio::time::sleep(self.timing.debounce).await;
                let now = self.generation(chat_id);
                if now == seen {
                    break;
                }
                seen = now;
            }
            let started = Instant::now();
            let mut attempt = 0;
            let result = loop {
                match job(chat_id).await {
                    Err(e) if e.transient && attempt < self.timing.retries.len() => {
                        tracing::debug!(error = %e, attempt, "memory ingest failed; retrying");
                        tokio::time::sleep(self.timing.retries[attempt]).await;
                        attempt += 1;
                    }
                    other => break other,
                }
            };
            let trace = self.pending().get(&chat_id).and_then(|p| p.trace.clone());
            match &result {
                Ok(report) => {
                    if let Some(trace) = &trace {
                        trace.event(
                            "memory.ingested",
                            json!({ "status": report.status, "chunks": report.chunks, "ms": started.elapsed().as_millis() as u64 }),
                        );
                    }
                }
                Err(e) => {
                    tracing::warn!(%chat_id, error = %e, "giving up on the memory ingest");
                    if let Some(trace) = &trace {
                        trace.event("memory.failed", json!({ "error": e.message, "attempts": attempt + 1 }));
                    }
                }
            }
            let mut pending = self.pending();
            if pending.get(&chat_id).is_none_or(|p| p.generation == seen) {
                pending.remove(&chat_id);
                return;
            }
        }
    }
}

impl Helios {
    /// Queue an upload of the chat's transcript.
    pub(crate) fn remember(self: &Arc<Self>, chat_id: Uuid, trace: RunTrace) {
        if !self.config.features.memory {
            return;
        }
        let app = Arc::downgrade(self);
        let job: IngestJob = Arc::new(move |chat_id| {
            let app = app.clone();
            Box::pin(async move {
                let Some(app) = app.upgrade() else {
                    return Err(MemoryError { transient: false, message: "Helios is shutting down".into() });
                };
                app.upload_transcript(chat_id).await
            })
        });
        self.memory_writer.changed(chat_id, Some(trace), job);
    }

    async fn upload_transcript(&self, chat_id: Uuid) -> Result<IngestReport, MemoryError> {
        let local = |e: Error| MemoryError { transient: matches!(e, Error::Database(_)), message: e.to_string() };
        let gone = || MemoryError { transient: false, message: "the chat no longer exists".into() };
        let chat = self.store.chat(chat_id).await.map_err(local)?.ok_or_else(gone)?;
        let project = self.store.project(chat.project_id).await.map_err(local)?.ok_or_else(gone)?;
        let turns = transcript(&self.store.messages(chat_id).await.map_err(local)?, &chat.agent_name);
        if turns.is_empty() {
            return Ok(IngestReport { status: "unchanged", chunks: 0 });
        }
        self.memory
            .ingest_dialog(&Dialog {
                collection: project.collection,
                dialog_id: chat_id.to_string(),
                title: chat.title,
                turns,
                labels: dialog_labels(&chat.agent_name, &chat.user_fp),
                external_id: format!("helios:chat:{chat_id}"),
            })
            .await
    }
}

impl RunContext {
    /// Snippets of this user's earlier conversations in the project. Never fails the run.
    pub async fn recall(&self) -> Vec<Snippet> {
        let config = &self.app.config;
        let query = self.request.last_user_text();
        if !config.features.memory || config.memory_hits == 0 || query.trim().is_empty() {
            return Vec::new();
        }
        let started = Instant::now();
        let current = format!("dialog:{}", self.chat.id);
        let result = self
            .app
            .memory
            .search(&MemoryQuery {
                collection: self.project.collection.clone(),
                query: short(&query, 2_000),
                labels: vec![format!("user:{}", self.caller.user_fp)],
                // Two spare ones, because hits of this chat are dropped.
                limit: config.memory_hits as u32 + 2,
            })
            .await;
        let hits = match result {
            Ok(hits) => hits,
            Err(e) => {
                self.trace.event("memory.skipped", json!({ "reason": e.message }));
                return Vec::new();
            }
        };
        let hits: Vec<MemoryHit> =
            hits.into_iter().filter(|h| h.source_key != current).take(config.memory_hits).collect();
        self.trace.event(
            "memory.searched",
            json!({
                "query": self.trace.content(&query),
                "hits": hits.iter().map(|h| json!({ "title": h.title, "score": h.score })).collect::<Vec<_>>(),
                "ms": started.elapsed().as_millis() as u64,
            }),
        );
        let mut snippets = Vec::with_capacity(hits.len());
        for hit in hits {
            let chat = hit.source_key.strip_prefix("dialog:").and_then(|id| Uuid::parse_str(id).ok());
            let date = match chat {
                Some(id) => self.app.store.chat(id).await.ok().flatten().map(|c| c.updated_at),
                None => None,
            };
            snippets.push(Snippet { title: hit.title, text: hit.text, date });
        }
        snippets
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use serde_json::json;
    use sqlx::types::Json;

    use super::*;

    fn row(role: &str, content: serde_json::Value, tool_calls: Option<serde_json::Value>) -> MessageRow {
        MessageRow {
            seq: 0,
            role: role.into(),
            content: Json(content),
            tool_calls: tool_calls.map(Json),
            tool_call_id: None,
            run_id: None,
            content_hash: String::new(),
            created_at: DateTime::from_timestamp(1_764_806_400, 0).unwrap(),
        }
    }

    #[test]
    fn transcript_names_speakers_and_notes_tool_calls() {
        let turns = transcript(
            &[
                row("user", json!("weather?"), None),
                row(
                    "assistant",
                    json!(""),
                    Some(json!([{"id":"1","function":{"name":"get_weather","arguments":"{\"city\":\"Bern\"}"}}])),
                ),
                row("tool", json!("sunny"), None),
                row("system", json!("hidden"), None),
                row("assistant", json!("It is sunny."), None),
            ],
            "Ada",
        );
        let speakers: Vec<&str> = turns.iter().map(|t| t.speaker.as_str()).collect();
        assert_eq!(speakers, ["user", "Ada", "tool", "Ada"]);
        assert_eq!(turns[1].content, "_Called tool `get_weather`: {\"city\":\"Bern\"}_");
        assert_eq!(turns[2].content, "_Tool result:_ sunny");
        assert_eq!(turns[0].timestamp.timestamp(), 1_764_806_400);
        assert_eq!(dialog_labels("Research  Assistant!", "ab"), ["helios", "agent:research-assistant", "user:ab"]);
    }

    fn writer_with(failures: usize, transient: bool) -> (MemoryWriter, IngestJob, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let job: IngestJob = Arc::new(move |_| {
            let n = counter.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if n < failures {
                    Err(MemoryError { transient, message: "down".into() })
                } else {
                    Ok(IngestReport { status: "created", chunks: 1 })
                }
            })
        });
        let timing =
            Timing { debounce: Duration::from_secs(2), retries: vec![Duration::from_secs(1), Duration::from_secs(5)] };
        (MemoryWriter::new(timing), job, calls)
    }

    async fn settle() {
        tokio::time::sleep(Duration::from_secs(600)).await;
    }

    #[tokio::test(start_paused = true)]
    async fn bursts_are_coalesced() {
        let (writer, job, calls) = writer_with(0, true);
        let chat = Uuid::new_v4();
        for _ in 0..5 {
            writer.changed(chat, None, job.clone());
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0, "still debouncing");
        settle().await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(writer.backlog(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn transient_failures_follow_the_retry_schedule_then_give_up() {
        let (writer, job, calls) = writer_with(100, true);
        writer.changed(Uuid::new_v4(), None, job);
        tokio::time::sleep(Duration::from_millis(2_100)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        settle().await;
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert_eq!(writer.backlog(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn permanent_failures_are_not_retried() {
        let (writer, job, calls) = writer_with(100, false);
        writer.changed(Uuid::new_v4(), None, job);
        settle().await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}
