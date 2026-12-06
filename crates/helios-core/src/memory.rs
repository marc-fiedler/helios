//! Chat memory in Singularity (docs/INTEGRATIONS.md §3).
//!
//! Writing: [`MemoryWriter`] uploads the chat's finished turn loops (a user request and the agent's
//! answer to it) after a turn, debounced per chat and retried while Singularity is unavailable. Each
//! loop is one dialog, linked to the one before it and to earlier ones about the same topic; its
//! pictures are ingested through Singularity's picture pipeline. Reading: earlier turns of the same
//! user in the project become context snippets. Neither ever fails a chat.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use helios_proto::singularity::v1 as pb;
use pb::singularity_service_client::SingularityServiceClient;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tonic::Code;
use tonic::transport::{Channel, Endpoint};
use uuid::Uuid;

use crate::Helios;
use crate::chat::request::message_hash;
use crate::error::{Error, Result};
use crate::providers::content_text;
use crate::runs::context::RunContext;
use crate::store::chats::{ChatRow, MessageRow, StoredPicture};
use crate::trace::RunTrace;

/// Singularity's default upload limit, which bounds its gRPC requests.
const MAX_MESSAGE: usize = 128 * 1024 * 1024;
/// Singularity refuses a dialog with more pictures or bytes, text included, so extras stay behind.
const MAX_PICTURES: usize = 32;
const MAX_PICTURE_BYTES: usize = 120 * 1024 * 1024;
const SEARCH_TIMEOUT: Duration = Duration::from_secs(10);
const INGEST_TIMEOUT: Duration = Duration::from_secs(120);
const DELETE_TIMEOUT: Duration = Duration::from_secs(30);
const SNIPPET_CHARS: usize = 1_500;
const TOOL_NOTE_CHARS: usize = 2_000;
const TITLE_CHARS: usize = 80;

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
    /// `dialog_id` of the turn loop before this one.
    pub previous: Option<String>,
    pub topics: Vec<String>,
    /// Topics only connect turns of the same scope (the user).
    pub topic_scope: String,
    pub pictures: Vec<Picture>,
}

/// A picture of a turn loop, given to the model or returned by it.
#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    /// Index into the dialog's turns.
    pub turn: u32,
    pub name: String,
    pub content_type: String,
    pub data: Vec<u8>,
}

impl Dialog {
    /// Changes exactly when an upload would change something.
    fn fingerprint(&self) -> String {
        let mut hash = Sha256::new();
        let mut add = |part: &str| {
            hash.update(part.as_bytes());
            hash.update([0u8]);
        };
        for part in [&self.collection, &self.dialog_id, &self.title, &self.topic_scope] {
            add(part);
        }
        add(self.previous.as_deref().unwrap_or(""));
        add(&self.labels.join("\n"));
        add(&self.topics.join("\n"));
        for turn in &self.turns {
            add(&turn.speaker);
            add(&turn.content);
        }
        for picture in &self.pictures {
            add(&hex::encode(Sha256::digest(&picture.data)));
        }
        hex::encode(hash.finalize())
    }
}

#[derive(Debug, Clone)]
pub struct IngestReport {
    /// `created`, `updated` or `unchanged`.
    pub status: &'static str,
    pub chunks: u32,
    /// Why pictures could not be ingested; the dialog itself was.
    pub picture_errors: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct MemoryQuery {
    pub collection: String,
    pub query: String,
    pub labels: Vec<String>,
    pub limit: u32,
    /// Search the captions of pictures instead of dialogs.
    pub pictures: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MemoryHit {
    pub title: String,
    pub text: String,
    /// `dialog:<chat id>/<turn>`.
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
    /// Remove one dialog and the pictures only it uses. Fine when there is none.
    async fn delete_dialog(&self, collection: &str, dialog_id: &str) -> Result<(), MemoryError>;
    /// Remove a whole collection. Fine when there is none.
    async fn delete_collection(&self, collection: &str) -> Result<(), MemoryError>;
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
        let pictures = dialog
            .pictures
            .iter()
            .map(|p| pb::DialogPicture {
                turn: p.turn,
                data: p.data.clone(),
                content_type: p.content_type.clone(),
                name: p.name.clone(),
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
            previous_dialog_id: dialog.previous.clone().unwrap_or_default(),
            topics: dialog.topics.clone(),
            topic_scope: dialog.topic_scope.clone(),
            pictures,
        });
        request.set_timeout(INGEST_TIMEOUT);
        let response = self.client().ingest_dialog(request).await.map_err(memory_error)?.into_inner();
        let status = match response.status() {
            pb::IngestStatus::Created => "created",
            pb::IngestStatus::Updated => "updated",
            _ => "unchanged",
        };
        let picture_errors = response.pictures.into_iter().filter(|p| p.failed).map(|p| p.error).collect();
        Ok(IngestReport { status, chunks: response.chunks, picture_errors })
    }

    async fn search(&self, query: &MemoryQuery) -> Result<Vec<MemoryHit>, MemoryError> {
        let mut request = tonic::Request::new(pb::SearchRequest {
            query: query.query.clone(),
            projects: vec![query.collection.clone()],
            kinds: vec![if query.pictures { pb::DocumentKind::Image } else { pb::DocumentKind::Dialog } as i32],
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

    async fn delete_dialog(&self, collection: &str, dialog_id: &str) -> Result<(), MemoryError> {
        let mut request = tonic::Request::new(pb::DeleteDialogRequest {
            project_id: collection.to_string(),
            dialog_id: dialog_id.to_string(),
        });
        request.set_timeout(DELETE_TIMEOUT);
        self.client().delete_dialog(request).await.map_err(memory_error)?;
        Ok(())
    }

    async fn delete_collection(&self, collection: &str) -> Result<(), MemoryError> {
        let mut request = tonic::Request::new(pb::DeleteProjectRequest { project_id: collection.to_string() });
        request.set_timeout(DELETE_TIMEOUT);
        match self.client().delete_project(request).await {
            Ok(_) => Ok(()),
            Err(status) if status.code() == Code::NotFound => Ok(()),
            Err(status) => Err(memory_error(status)),
        }
    }

    async fn reachable(&self) -> bool {
        tokio::time::timeout(Duration::from_secs(2), self.endpoint.connect()).await.is_ok_and(|r| r.is_ok())
    }
}

pub(crate) fn slug(name: &str) -> String {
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

/// `data:image/…;base64,…` → content type and bytes. Anything else (web addresses above all) is
/// left alone: Helios never downloads what a message points at.
pub(crate) fn decode_picture(url: &str) -> Option<(String, Vec<u8>)> {
    let (content_type, data) = url.strip_prefix("data:")?.split_once(";base64,")?;
    if !content_type.starts_with("image/") {
        return None;
    }
    let data: String = data.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    let bytes = base64::engine::general_purpose::STANDARD.decode(data).ok()?;
    (!bytes.is_empty()).then(|| (content_type.to_string(), bytes))
}

/// Cut embedded pictures out of `text`, which would otherwise be embedded as base64 noise.
/// `![alt](data:…)` and bare data URLs become `[picture: alt]`.
fn take_pictures(text: &str) -> (String, Vec<(String, String, Vec<u8>)>) {
    let mut out = String::new();
    let mut pictures = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("data:image/") {
        let candidate = &rest[start..];
        let Some(marker) = candidate.find(";base64,").filter(|m| *m < 64) else {
            out.push_str(&rest[..start + 5]);
            rest = &rest[start + 5..];
            continue;
        };
        let payload = marker + ";base64,".len();
        let end = candidate[payload..]
            .find(|c: char| !(c.is_ascii_alphanumeric() || "+/=".contains(c)))
            .map_or(candidate.len(), |i| payload + i);
        let Some((content_type, bytes)) = decode_picture(&candidate[..end]) else {
            out.push_str(&rest[..start + end]);
            rest = &rest[start + end..];
            continue;
        };
        let (mut before, mut after, mut alt) = (&rest[..start], &candidate[end..], "");
        // A Markdown image goes as a whole, keeping its description.
        if let Some(open) = before.strip_suffix("](").and_then(|b| b.rfind("![").map(|i| (b, i)))
            && let Some(close) = after.find(')')
        {
            alt = &open.0[open.1 + 2..];
            before = &before[..open.1];
            after = &after[close + 1..];
        }
        out.push_str(before);
        out.push_str(&if alt.is_empty() { "[picture]".to_string() } else { format!("[picture: {alt}]") });
        pictures.push((alt.to_string(), content_type, bytes));
        rest = after;
    }
    out.push_str(rest);
    (out, pictures)
}

/// Pictures shown with a message but not part of its content, by the message's position.
pub type Shown = HashMap<i32, Vec<StoredPicture>>;

/// The visible transcript: what the user saw, tool traffic as short notes, pictures apart.
pub fn transcript<'a>(
    messages: impl IntoIterator<Item = &'a MessageRow>,
    agent_name: &str,
    shown: &Shown,
) -> (Vec<Turn>, Vec<Picture>) {
    let mut turns = Vec::new();
    let mut pictures: Vec<Picture> = Vec::new();
    for m in messages {
        let speaker = match m.role.as_str() {
            "user" => "user",
            "assistant" => agent_name,
            "tool" => "tool",
            _ => continue,
        };
        // Pictures sent as content parts, then those embedded in the text.
        let attached = m
            .content
            .0
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|part| part.pointer("/image_url/url").and_then(Value::as_str))
            .filter_map(decode_picture)
            .map(|(content_type, data)| (String::new(), content_type, data));
        let attached: Vec<_> = attached.collect();
        let (text, embedded) = take_pictures(content_text(&m.content.0).trim());
        let mut content = text;
        if m.role == "tool" {
            content = format!("_Tool result:_ {}", short(&content, TOOL_NOTE_CHARS));
        }
        let calls = m.tool_calls.as_ref().and_then(|c| c.0.as_array().cloned()).unwrap_or_default();
        for call in calls {
            let name = call.pointer("/function/name").and_then(|v| v.as_str()).unwrap_or("tool");
            let arguments = call.pointer("/function/arguments").and_then(|v| v.as_str()).unwrap_or("");
            if !content.is_empty() {
                content.push('\n');
            }
            content.push_str(&format!("_Called tool `{name}`: {}_", short(arguments, 300)));
        }
        let delivered = shown.get(&m.seq).map(Vec::as_slice).unwrap_or_default();
        if content.is_empty() {
            // An answer may be nothing but a picture; its turn still has to exist.
            if attached.is_empty() && delivered.is_empty() {
                continue;
            }
            content = "[picture]".to_string();
        }
        let turn = turns.len() as u32;
        // An answer can both embed a picture in its text and hand it over as a file.
        let mut found: Vec<(String, String, Vec<u8>)> = attached.into_iter().chain(embedded).collect();
        for p in delivered {
            if !found.iter().any(|(_, _, data)| *data == p.data) {
                found.push((String::new(), p.content_type.clone(), p.data.clone()));
            }
        }
        for (alt, content_type, data) in found {
            let bytes: usize = pictures.iter().map(|p| p.data.len()).sum();
            if pictures.len() >= MAX_PICTURES || bytes + data.len() > MAX_PICTURE_BYTES {
                continue;
            }
            let name = if alt.is_empty() { format!("Picture from {speaker}") } else { alt };
            pictures.push(Picture { turn, name, content_type, data });
        }
        turns.push(Turn { speaker: speaker.to_string(), content, timestamp: m.created_at });
    }
    (turns, pictures)
}

/// One request and everything that answered it.
pub struct TurnLoop<'a> {
    /// Position of the user message: the loop's identity within the chat.
    pub seq: i32,
    pub messages: Vec<&'a MessageRow>,
}

impl TurnLoop<'_> {
    /// Answered: it ends with something the agent said, not with a pending tool call.
    pub fn complete(&self, shown: &Shown) -> bool {
        self.messages.last().is_some_and(|m| {
            m.role == "assistant"
                && m.tool_calls.as_ref().and_then(|c| c.0.as_array()).is_none_or(Vec::is_empty)
                && (!content_text(&m.content.0).trim().is_empty() || shown.contains_key(&m.seq))
        })
    }
}

/// Group a chat into loops. An answer belongs to the request of its own run — a long run's answer
/// can land after later questions — and otherwise (a regenerated answer) to the latest request.
pub fn turn_loops(messages: &[MessageRow]) -> Vec<TurnLoop<'_>> {
    let mut loops: Vec<TurnLoop> = Vec::new();
    for m in messages {
        if m.role == "user" {
            loops.push(TurnLoop { seq: m.seq, messages: vec![m] });
            continue;
        }
        let own = loops.iter().rposition(|l| m.run_id.is_some() && l.messages[0].run_id == m.run_id);
        if let Some(index) = own.or_else(|| loops.len().checked_sub(1)) {
            loops[index].messages.push(m);
        }
    }
    loops
}

/// The finished loops of a chat as dialogs, oldest first, each pointing at the one before it.
/// `speakers` names the Agent that answered each run, when it differs from the chat's current one.
pub fn loop_dialogs(
    chat: &ChatRow,
    collection: &str,
    messages: &[MessageRow],
    topics: &HashMap<Uuid, Vec<String>>,
    speakers: &HashMap<Uuid, String>,
    shown: &Shown,
) -> Vec<(i32, Dialog)> {
    let mut dialogs: Vec<(i32, Dialog)> = Vec::new();
    for turn_loop in turn_loops(messages).iter().filter(|l| l.complete(shown)) {
        let run = turn_loop.messages.last().and_then(|m| m.run_id);
        let agent_name = run.and_then(|id| speakers.get(&id)).unwrap_or(&chat.agent_name);
        let (turns, pictures) = transcript(turn_loop.messages.iter().copied(), agent_name, shown);
        let Some(request) = turns.first() else { continue };
        let first_line = request.content.lines().next().unwrap_or_default();
        let dialog_id = format!("{}/{}", chat.id, turn_loop.seq);
        let mut labels = dialog_labels(agent_name, &chat.user_fp);
        labels.push(chat_label(chat.id));
        dialogs.push((
            turn_loop.seq,
            Dialog {
                collection: collection.to_string(),
                title: short(first_line, TITLE_CHARS),
                labels,
                external_id: format!("helios:chat:{}:turn:{}", chat.id, turn_loop.seq),
                previous: dialogs.last().map(|(_, d)| d.dialog_id.clone()),
                topics: run.and_then(|id| topics.get(&id)).cloned().unwrap_or_default(),
                topic_scope: chat.user_fp.clone(),
                dialog_id,
                turns,
                pictures,
            },
        ));
    }
    dialogs
}

/// The position of the turn loop behind a hit of this chat (`dialog:<chat id>/<seq>`).
fn turn_of(chat_id: Uuid, source_key: &str) -> Option<i32> {
    let (chat, seq) = source_key.strip_prefix("dialog:")?.split_once('/')?;
    (Uuid::parse_str(chat).ok()? == chat_id).then(|| seq.parse().ok())?
}

pub(crate) fn chat_label(chat_id: Uuid) -> String {
    format!("chat:{chat_id}")
}

pub fn dialog_labels(agent_name: &str, user_fp: &str) -> Vec<String> {
    vec!["helios".into(), format!("agent:{}", slug(agent_name)), format!("user:{user_fp}")]
}

/// "Earlier in this conversation" for a prompt; `None` without snippets.
pub fn context_block(snippets: &[Snippet]) -> Option<String> {
    if snippets.is_empty() {
        return None;
    }
    let mut block = String::from(
        "## Earlier in this conversation\nExcerpts from this conversation's memory. Use them only when relevant.\n",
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
                            json!({
                                "status": report.status,
                                "chunks": report.chunks,
                                "picture_errors": report.picture_errors,
                                "ms": started.elapsed().as_millis() as u64,
                            }),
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

    /// Upload the finished turn loops Singularity does not have yet.
    async fn upload_transcript(&self, chat_id: Uuid) -> Result<IngestReport, MemoryError> {
        let local = |e: Error| MemoryError { transient: matches!(e, Error::Database(_)), message: e.to_string() };
        let gone = || MemoryError { transient: false, message: "the chat no longer exists".into() };
        // A deletion must not be overtaken by an upload that creates the collection again.
        let _lock = self.chat_locks.lock(chat_id).await;
        let chat = self.store.chat(chat_id).await.map_err(local)?.ok_or_else(gone)?;
        let messages = self.store.messages(chat_id).await.map_err(local)?;
        let topics = self.store.run_topics(chat_id).await.map_err(local)?;
        let speakers = self.store.run_agent_names(chat_id).await.map_err(local)?;
        let shown = self.store.message_pictures(chat_id).await.map_err(local)?;
        let uploaded = self.store.memory_turns(chat_id).await.map_err(local)?;
        let purged: HashSet<i32> = turn_loops(&messages)
            .iter()
            .filter(|l| l.messages.last().and_then(|m| m.run_id).is_some_and(|id| !speakers.contains_key(&id)))
            .map(|l| l.seq)
            .collect();
        let mut report = IngestReport { status: "unchanged", chunks: 0, picture_errors: Vec::new() };
        for (seq, dialog) in loop_dialogs(&chat, &chat.collection, &messages, &topics, &speakers, &shown) {
            let fingerprint = dialog.fingerprint();
            // A turn whose run was purged has lost its topics and speaker: keep what Singularity has
            // instead of overwriting it with less.
            if uploaded.get(&seq).is_some_and(|known| *known == fingerprint || purged.contains(&seq)) {
                continue;
            }
            let result = self.memory.ingest_dialog(&dialog).await?;
            self.store.set_memory_turn(chat_id, seq, &fingerprint).await.map_err(local)?;
            if report.status != "created" && result.status != "unchanged" {
                report.status = result.status;
            }
            report.chunks += result.chunks;
            report.picture_errors.extend(result.picture_errors);
        }
        Ok(report)
    }
}

impl RunContext {
    /// Context from the active conversation's own memory: what the Agent looks like and the earlier
    /// turns the client did not send. Never fails the run.
    pub async fn recall(&self) -> Vec<Snippet> {
        let config = &self.app.config;
        if !config.features.memory {
            return Vec::new();
        }
        self.store_identity().await;
        let mut snippets = Vec::new();
        snippets.extend(self.picture_snippet().await);
        let query = self.request.last_user_text();
        if config.memory_hits == 0 || query.trim().is_empty() {
            return snippets;
        }
        let started = Instant::now();
        let result = self
            .app
            .memory
            .search(&MemoryQuery {
                collection: self.chat.collection.clone(),
                query: short(&query, 2_000),
                labels: vec![chat_label(self.chat.id)],
                // Spare ones, because turns the client sent are dropped.
                limit: (config.memory_hits as u32 * 4).min(50),
                pictures: false,
            })
            .await;
        let hits = match result {
            Ok(hits) => hits,
            Err(e) => {
                self.trace.event("memory.skipped", json!({ "reason": e.message }));
                return snippets;
            }
        };
        // Turns the client resent are in the history already.
        let sent: HashSet<String> = self.request.history.iter().map(message_hash).collect();
        let stored = self.app.store.messages(self.chat.id).await.unwrap_or_default();
        let by_seq: HashMap<i32, &MessageRow> = stored.iter().map(|m| (m.seq, m)).collect();
        let hits: Vec<(Option<DateTime<Utc>>, MemoryHit)> = hits
            .into_iter()
            .filter_map(|hit| {
                let row = turn_of(self.chat.id, &hit.source_key).and_then(|seq| by_seq.get(&seq));
                if row.is_some_and(|m| sent.contains(&m.content_hash)) {
                    return None;
                }
                Some((row.map(|m| m.created_at), hit))
            })
            .take(config.memory_hits)
            .collect();
        self.trace.event(
            "memory.searched",
            json!({
                "query": self.trace.content(&query),
                "collection": self.chat.collection,
                "hits": hits.iter().map(|(_, h)| json!({ "title": h.title, "score": h.score })).collect::<Vec<_>>(),
                "ms": started.elapsed().as_millis() as u64,
            }),
        );
        snippets.extend(hits.into_iter().map(|(date, hit)| Snippet { title: hit.title, text: hit.text, date }));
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
        let (turns, pictures) = transcript(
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
            &Shown::new(),
        );
        assert!(pictures.is_empty());
        let speakers: Vec<&str> = turns.iter().map(|t| t.speaker.as_str()).collect();
        assert_eq!(speakers, ["user", "Ada", "tool", "Ada"]);
        assert_eq!(turns[1].content, "_Called tool `get_weather`: {\"city\":\"Bern\"}_");
        assert_eq!(turns[2].content, "_Tool result:_ sunny");
        assert_eq!(turns[0].timestamp.timestamp(), 1_764_806_400);
        assert_eq!(dialog_labels("Research  Assistant!", "ab"), ["helios", "agent:research-assistant", "user:ab"]);
    }

    #[test]
    fn pictures_are_cut_out_of_questions_and_answers() {
        let png = "data:image/png;base64,iVBORw0KGgo=";
        let (turns, pictures) = transcript(
            &[
                row(
                    "user",
                    json!([{"type":"text","text":"what is this?"},{"type":"image_url","image_url":{"url":png}},
                           {"type":"image_url","image_url":{"url":"https://example.test/a.png"}}]),
                    None,
                ),
                row("assistant", json!(format!("Here: ![a sketch]({png}) and {png} done.")), None),
            ],
            "Ada",
            &Shown::new(),
        );
        assert_eq!(turns[1].content, "Here: [picture: a sketch] and [picture] done.");
        assert!(!turns[0].content.contains("base64"));
        let seen: Vec<(u32, &str)> = pictures.iter().map(|p| (p.turn, p.name.as_str())).collect();
        assert_eq!(seen, [(0, "Picture from user"), (1, "a sketch"), (1, "Picture from Ada")]);
        assert!(pictures.iter().all(|p| p.content_type == "image/png" && p.data.len() == 8));
        assert_eq!(take_pictures("data:image/ is a prefix").0, "data:image/ is a prefix");
    }

    #[test]
    fn only_answered_loops_count_and_answers_find_their_own_request() {
        let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
        let at = |seq: i32, role: &str, run: Uuid| MessageRow { seq, run_id: Some(run), ..row(role, json!("x"), None) };
        // A long run's answer lands after a status question and its answer.
        let messages =
            [at(0, "user", first), at(1, "user", second), at(2, "assistant", second), at(3, "assistant", first)];
        let loops = turn_loops(&messages);
        let seqs: Vec<Vec<i32>> = loops.iter().map(|l| l.messages.iter().map(|m| m.seq).collect()).collect();
        assert_eq!(seqs, [vec![0, 3], vec![1, 2]]);
        assert!(loops.iter().all(|l| l.complete(&Shown::new())));
        // Still waiting for an answer; and a regenerated answer of another run.
        assert!(!turn_loops(&messages[..1])[0].complete(&Shown::new()));
        let regenerated = [at(0, "user", first), at(1, "assistant", second)];
        assert!(turn_loops(&regenerated)[0].complete(&Shown::new()));
        assert_eq!(turn_of(first, &format!("dialog:{first}/4")), Some(4));
        assert_eq!(turn_of(second, &format!("dialog:{first}/4")), None);
        assert_eq!(turn_of(first, "dialog:identity"), None);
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
                    Ok(IngestReport { status: "created", chunks: 1, picture_errors: Vec::new() })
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

    #[test]
    fn delivered_pictures_belong_to_the_answer() {
        let picture = |data: &[u8]| StoredPicture { content_type: "image/png".into(), data: data.to_vec() };
        let shown = Shown::from([(1, vec![picture(b"one"), picture(b"one"), picture(b"two")])]);
        let messages = [row("user", json!("draw"), None), MessageRow { seq: 1, ..row("assistant", json!(""), None) }];
        assert!(turn_loops(&messages)[0].complete(&shown));
        assert!(!turn_loops(&messages)[0].complete(&Shown::new()));
        let (turns, pictures) = transcript(&messages, "Ada", &shown);
        assert_eq!(turns[1].content, "[picture]");
        let found: Vec<(u32, &[u8])> = pictures.iter().map(|p| (p.turn, p.data.as_slice())).collect();
        assert_eq!(found, [(1, b"one".as_slice()), (1, b"two".as_slice())]);
    }
}
