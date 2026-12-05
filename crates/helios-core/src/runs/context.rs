//! What one executing run knows, and the only way it calls models.

use std::sync::{Arc, Mutex};

use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::manager::RunHandle;
use super::{RunStatus, UsageBreakdown};
use crate::Helios;
use crate::auth::Caller;
use crate::chat::request::NormalizedRequest;
use crate::gravity::Agent;
use crate::mcp::pool::McpPool;
use crate::orchestrator::settings::{ResolvedModel, RunSettings};
use crate::providers::metered::{self, CallContext, Completion};
use crate::providers::{ChatCall, ChatStream, ProviderError};
use crate::store::chats::{ChatRow, ProjectRow};
use crate::trace::RunTrace;

pub struct RunContext {
    pub app: Arc<Helios>,
    pub handle: Arc<RunHandle>,
    pub caller: Caller,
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

    /// Run a call to its end, forwarding text to `on_text`, and count its tokens.
    #[allow(clippy::too_many_arguments)]
    pub async fn call(
        &self,
        model: &ResolvedModel,
        call: ChatCall,
        run_agent_id: Option<Uuid>,
        cancel: CancellationToken,
        trace: &RunTrace,
        on_text: impl FnMut(&str),
    ) -> Result<(Uuid, Completion), ProviderError> {
        let purpose = call.purpose;
        let (id, stream) = self.start_call(model, call, run_agent_id, cancel, trace).await?;
        let completion = metered::collect(stream, on_text).await?;
        self.usage.lock().unwrap_or_else(|e| e.into_inner()).add(purpose, completion.usage);
        Ok((id, completion))
    }
}
