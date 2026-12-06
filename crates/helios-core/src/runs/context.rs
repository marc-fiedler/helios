//! What one executing run knows, and the only way it calls models.

use std::sync::{Arc, Mutex};

use futures::StreamExt;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::events::{Delivery, RunEvent};
use super::manager::RunHandle;
use super::{RunStatus, UsageBreakdown};
use crate::Helios;
use crate::auth::Caller;
use crate::chat::request::NormalizedRequest;
use crate::gravity::{Agent, Identity};
use crate::mcp::pool::McpPool;
use crate::media::{self, Media};
use crate::orchestrator::select::Probe;
use crate::orchestrator::settings::{ResolvedModel, RunSettings};
use crate::providers::metered::{self, CallContext, Completion};
use crate::providers::{ChatCall, ChatStream, ProviderError, ProviderErrorKind, Purpose};
use crate::store::chats::ChatRow;
use crate::store::projects::ProjectRow;
use crate::trace::RunTrace;

pub struct RunContext {
    pub app: Arc<Helios>,
    pub handle: Arc<RunHandle>,
    pub caller: Caller,
    /// The Gravity user behind the caller's key.
    pub user: Identity,
    pub agent: Agent,
    pub project: ProjectRow,
    pub chat: ChatRow,
    pub settings: RunSettings,
    pub request: NormalizedRequest,
    /// The earlier run whose answer this one delivers first.
    pub delivers: Option<Uuid>,
    /// This run's MCP connections.
    pub mcp: McpPool,
    /// The root of the run's span tree.
    pub trace: RunTrace,
    usage: Mutex<UsageBreakdown>,
}

impl RunContext {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        app: Arc<Helios>,
        handle: Arc<RunHandle>,
        caller: Caller,
        user: Identity,
        agent: Agent,
        project: ProjectRow,
        chat: ChatRow,
        settings: RunSettings,
        request: NormalizedRequest,
        trace: RunTrace,
        delivers: Option<Uuid>,
    ) -> Self {
        Self {
            app,
            handle,
            caller,
            user,
            agent,
            project,
            chat,
            settings,
            request,
            delivers,
            mcp: McpPool::default(),
            trace,
            usage: Mutex::default(),
        }
    }

    pub fn run_id(&self) -> Uuid {
        self.handle.run_id
    }

    pub fn cancel(&self) -> &CancellationToken {
        &self.handle.cancel
    }

    /// Continue counting where a suspended run stopped.
    pub fn add_earlier_usage(&self, earlier: UsageBreakdown) {
        let mut usage = self.usage.lock().unwrap_or_else(|e| e.into_inner());
        for (purpose, tokens) in earlier.0 {
            usage.0.entry(purpose).or_default().add(tokens);
        }
    }

    pub fn usage(&self) -> UsageBreakdown {
        self.usage.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Move the run to a new state.
    pub async fn status(&self, status: RunStatus) {
        self.handle.set_status(status);
        if let Err(e) = self.app.store.set_run_status(self.run_id(), status.as_str()).await {
            tracing::warn!(error = %e, "could not record the run status");
        }
    }

    /// Hand a file to the client, embedded. One that cannot be delivered is said so in the answer
    /// rather than silently dropped.
    pub async fn show(&self, media: &Media, trace: &RunTrace) {
        let events = &self.handle.events;
        let kind = media.kind.as_str();
        match media::embed(media, self.app.config.max_media_bytes).await {
            Ok(file) => {
                let bytes = file.url.len();
                match events.push_media(file) {
                    Delivery::Added => trace.event("media.forwarded", json!({ "kind": kind, "encoded_bytes": bytes })),
                    Delivery::Repeated => {}
                    Delivery::Full => {
                        trace.event("media.rejected", json!({ "kind": kind, "reason": "too many files in this run" }))
                    }
                }
            }
            Err(reason) => {
                trace.event("media.rejected", json!({ "kind": kind, "reason": reason }));
                events.push(RunEvent::Delta(format!("\n\n_A generated {kind} could not be delivered: {reason}._")));
            }
        }
    }

    /// Start a metered, traced call on `model`; returns the id of its `llm_calls` row.
    pub async fn start_call(
        &self,
        model: &ResolvedModel,
        mut call: ChatCall,
        run_agent_id: Option<Uuid>,
        cancel: CancellationToken,
        trace: &RunTrace,
    ) -> Result<(Uuid, ChatStream), ProviderError> {
        // The provider's credentials must never reach this run's trace.
        for secret in self.app.decrypt_credentials(&model.provider).unwrap_or_default().values() {
            trace.redactor.add(secret);
        }
        call.model = model.model.model_id.clone();
        let context = CallContext {
            run_id: Some(self.run_id()),
            run_agent_id,
            provider_id: model.provider.id,
            model_row_id: Some(model.model.id),
            provider_name: model.provider.name.clone(),
        };
        metered::start(self.app.store.clone(), Arc::new(trace.clone()), model.instance.clone(), context, call, cancel)
            .await
    }

    /// Run a call to its end, forwarding text to `on_text`, and count its tokens. `probe` sees what
    /// the model sends as it arrives.
    #[allow(clippy::too_many_arguments)]
    pub async fn call(
        &self,
        model: &ResolvedModel,
        call: ChatCall,
        run_agent_id: Option<Uuid>,
        cancel: CancellationToken,
        trace: &RunTrace,
        probe: Option<Arc<Probe>>,
        on_text: impl FnMut(&str),
    ) -> Result<(Uuid, Completion), ProviderError> {
        let purpose = call.purpose;
        let model_id = model.model.id;
        let app = self.app.clone();
        let _running = self.app.activity.running(model_id);
        let result = async {
            let (id, stream) = self.start_call(model, call, run_agent_id, cancel, trace).await?;
            let mut answered = false;
            let stream: ChatStream = Box::pin(stream.inspect(move |item| {
                if let Ok(event) = item {
                    // Awake from its first sign of life, not only once it is done.
                    if !std::mem::replace(&mut answered, true) {
                        app.activity.answered(model_id);
                    }
                    if let Some(probe) = &probe {
                        probe.see(event);
                    }
                }
            }));
            Ok::<_, ProviderError>((id, metered::collect(stream, on_text).await?))
        }
        .await;
        match &result {
            Ok(_) => {
                self.app.activity.answered(model_id);
                self.app.activity.count(model_id, true);
            }
            Err(e) if !matches!(e.kind, ProviderErrorKind::Cancelled | ProviderErrorKind::BadRequest) => {
                self.app.activity.failed(model_id);
                self.app.activity.count(model_id, false);
            }
            Err(_) => {}
        }
        let (id, completion) = result?;
        self.usage.lock().unwrap_or_else(|e| e.into_inner()).add(purpose, completion.usage);
        // The planner's answer is for Helios; everything else may hand the user files.
        if purpose != Purpose::Plan {
            for media in &completion.media {
                self.show(media, trace).await;
            }
        }
        Ok((id, completion))
    }
}
