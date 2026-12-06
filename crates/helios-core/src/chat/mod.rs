//! The chat entry point: resolve who, where and with which models, then start a run.

pub mod request;
pub mod respond;
pub mod types;

use std::sync::Arc;

use serde_json::{Value, json};
use uuid::Uuid;

use self::request::{NormalizedRequest, message_hash, normalize, reconcile};
use self::types::{ChatCompletionRequest, ChatHeaders};
use crate::Helios;
use crate::auth::Caller;
use crate::error::{Error, Result};
use crate::orchestrator::settings::RunSettings;
use crate::persona::introduce;
use crate::projects::Workspace;
use crate::providers::{Role, TokenUsage};
use crate::runs::context::RunContext;
use crate::runs::events::RunEvent;
use crate::runs::execute::Mode;
use crate::runs::suspend::{Suspended, trailing_tool_results};
use crate::runs::{RunHandle, RunStatus, RunStream, execute};
use crate::store::chats::NewMessage;
use crate::store::runs::NewRun;
use crate::trace::Redactor;

/// Introduces an earlier result that is delivered late.
const PENDING_PREFIX: &str = "Here is the result of your earlier request:\n\n";

/// A started run, for the surface to render.
pub struct ChatStart {
    pub chat_id: Uuid,
    pub run_id: Uuid,
    pub project: String,
    pub project_id: Uuid,
    /// The Agent's name, reported as `model`.
    pub model: String,
    pub created: i64,
    pub request: NormalizedRequest,
    pub handle: Arc<RunHandle>,
}

impl ChatStart {
    pub fn events(&self) -> RunStream {
        self.handle.events.subscribe()
    }
}

impl Helios {
    /// The client received the end of this run: nothing is left to deliver.
    pub(crate) async fn mark_delivered(&self, chat_id: Uuid, run_id: Uuid) {
        if let Err(e) = self.store.clear_pending(chat_id, run_id).await {
            tracing::warn!(error = %e, "could not mark the result as delivered");
        }
    }

    /// The secrets known before a run starts. Everything persisted or traced for it passes this.
    fn redactor(&self, caller: &Caller, settings: &RunSettings) -> Redactor {
        let redactor = Redactor::default();
        redactor.add(caller.access_key.expose());
        redactor.add(self.config.snakenet_token.expose());
        if let Some(token) = &caller.snakenet_token {
            redactor.add(token.expose());
        }
        redactor.add(self.config.admin_token.expose());
        for value in self.secret_resolver.known_values() {
            redactor.add(&value);
        }
        for model in std::iter::once(&settings.orchestrator).chain(&settings.pool) {
            for secret in self.decrypt_credentials(&model.provider).unwrap_or_default().values() {
                redactor.add(secret);
            }
        }
        redactor
    }

    /// Persist the turns of the request that are new to the chat. Content is stored redacted; the
    /// hash is of the original, so the client's resent history still matches.
    async fn store_new_turns(
        &self,
        chat_id: Uuid,
        run_id: Uuid,
        request: &NormalizedRequest,
        redactor: &Redactor,
    ) -> Result<()> {
        let stored: Vec<_> = self
            .store
            .messages(chat_id)
            .await?
            .into_iter()
            .map(|m| {
                let role = match m.role.as_str() {
                    "user" => Role::User,
                    "assistant" => Role::Assistant,
                    "tool" => Role::Tool,
                    _ => Role::System,
                };
                (role, m.content_hash)
            })
            .collect();
        let incoming: Vec<_> = request.history.iter().map(|m| (m.role, message_hash(m))).collect();
        let update = reconcile(&stored, &incoming, request.chat_id.is_some());
        let new: Vec<NewMessage> = update
            .append
            .iter()
            .map(|&i| {
                let m = &request.history[i];
                NewMessage {
                    role: m.role.as_str(),
                    content: redactor.value(m.content.clone()),
                    tool_calls: (!m.tool_calls.is_empty())
                        .then(|| redactor.value(serde_json::to_value(&m.tool_calls).unwrap_or(Value::Null))),
                    tool_call_id: m.tool_call_id.clone(),
                    content_hash: incoming[i].1.clone(),
                    pictures: Vec::new(),
                }
            })
            .collect();
        if update.keep.is_none() && new.is_empty() {
            return Ok(());
        }
        self.store.write_messages(chat_id, run_id, update.keep.map(|k| k as i32), &new).await
    }

    /// Start a run for a chat completion request. Everything that deserves an HTTP error status
    /// happens here; the run itself continues in the background.
    pub async fn chat(
        self: &Arc<Self>,
        caller: Caller,
        request: &ChatCompletionRequest,
        headers: &ChatHeaders,
    ) -> Result<ChatStart> {
        let request = normalize(request, headers)?;
        // Asking who the caller is also verifies the access key.
        let user = self.identity(&caller).await?;
        let mut settings = self.run_settings().await?;
        let Workspace { mut project, mut chat, project_created, chat_created } =
            self.request_workspace(&caller, &user, request.project.as_deref(), request.chat_id.as_deref()).await?;
        // The project decides who answers; `model` only matters while it has no Agent.
        let agent = self.project_agent(&caller, &user, &mut project, &request.model).await?;
        if let Some(prompt) = self.orchestrator_prompt(&caller, &project).await? {
            settings.system_prompt = prompt;
        }
        if chat.agent_id != agent.meta.id || chat.agent_name != agent.meta.name {
            self.store.set_chat_agent(chat.id, &agent.meta.id, &agent.meta.name).await?;
            (chat.agent_id, chat.agent_name) = (agent.meta.id.clone(), agent.meta.name.clone());
        }
        let redactor = self.redactor(&caller, &settings);

        // Tool results continue the run that asked for them; anything else is a new run.
        let results = trailing_tool_results(&request);
        let waiting = self.store.awaiting_run(chat.id).await?;
        let mut resumed = None;
        if !results.is_empty() {
            let conflict = || Error::RunConflict("no run of this chat is waiting for tool results".into());
            let run = waiting.as_ref().ok_or_else(conflict)?;
            let state = run.suspended.as_ref().ok_or_else(conflict)?;
            let suspended: Suspended = serde_json::from_value(state.0.clone())
                .map_err(|e| Error::Internal(format!("unreadable run state: {e}")))?;
            suspended.check(&results)?;
            if !self.store.claim_run(run.id, RunStatus::Preparing.as_str()).await? {
                return Err(conflict());
            }
            resumed = Some((run.id, suspended));
        } else if let Some(abandoned) = &waiting
            && self.store.claim_run(abandoned.id, RunStatus::Cancelled.as_str()).await?
        {
            // The client moved on without answering the tool calls.
            self.store.close_open_agents(abandoned.id).await?;
            self.store
                .finish_run(
                    abandoned.id,
                    RunStatus::Cancelled.as_str(),
                    abandoned.final_text.as_deref(),
                    Some("abandoned"),
                    Some("the client sent a new message instead of the tool results"),
                    TokenUsage {
                        prompt_tokens: abandoned.prompt_tokens.max(0) as u64,
                        completion_tokens: abandoned.completion_tokens.max(0) as u64,
                        cached_tokens: 0,
                    },
                    true,
                )
                .await?;
        }

        let run_id = resumed.as_ref().map_or_else(Uuid::now_v7, |(run_id, _)| *run_id);
        // A chat with a working run gets a control turn: status, stop or something else.
        let active = if resumed.is_some() { None } else { self.runs.active_on_chat(chat.id) };
        let limit = self.config.max_runs_per_user;
        let handle = match self.runs.register(run_id, chat.id, &caller.user_fp, active.is_some(), limit) {
            Ok(handle) => handle,
            Err(e) => {
                // Give a claimed run back to its waiting state.
                if let Some((run_id, suspended)) = &resumed {
                    let state = serde_json::to_value(suspended).unwrap_or(Value::Null);
                    self.store.suspend_run(*run_id, &state).await?;
                    self.store.set_run_status(*run_id, RunStatus::AwaitingClientTool.as_str()).await?;
                }
                return Err(e);
            }
        };
        if resumed.is_none() {
            let new = NewRun {
                id: run_id,
                chat_id: chat.id,
                project_id: project.id,
                user_fp: &caller.user_fp,
                agent_id: &agent.meta.id,
                agent_name: &agent.meta.name,
                status: RunStatus::Preparing.as_str(),
            };
            if let Err(e) = self.store.insert_run(new).await {
                self.runs.remove(run_id);
                return Err(e);
            }
        }

        self.store_new_turns(chat.id, run_id, &request, &redactor).await?;

        let mut trace = self.tracer.run(run_id, chat.id, project.id, &caller.user_fp);
        trace.redactor = redactor;
        trace.event(
            "request.received",
            json!({
                "endpoint": "/v1/chat/completions",
                "stream": request.stream,
                "message_count": request.history.len(),
                "client_tools": request.tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
                "client_user": request.client_user,
                "sampling": request.sampling,
            }),
        );
        trace.event(
            "gravity.agent_loaded",
            json!({ "agent_id": agent.meta.id, "name": agent.meta.name, "version": agent.meta.version, "cached": agent.cached }),
        );
        trace.event(
            "project.resolved",
            json!({
                "name": project.name,
                "id": project.id,
                "created": project_created,
                "requested_model": request.model,
                "orchestrator_agent": project.orchestrator_agent_name,
            }),
        );
        trace.event(
            "chat.resolved",
            json!({
                "chat_id": chat.id,
                "created": chat_created,
                "active": request.chat_id.is_none(),
                "collection": chat.collection,
            }),
        );

        // A result nobody received yet comes first, exactly once.
        let mut pending = None;
        if active.is_none()
            && resumed.is_none()
            && let Some((earlier, text)) = self.store.take_pending(chat.id).await?
        {
            trace.event("pending.delivered", json!({ "run_id": earlier }));
            handle.events.push(RunEvent::Delta(format!("{PENDING_PREFIX}{text}\n\n---\n\n")));
            pending = Some(earlier);
        }
        let mode = match (resumed, active) {
            (Some((_, suspended)), _) => {
                trace.event("client_tool.resumed", json!({ "tool_call_ids": suspended.tool_call_ids }));
                Mode::Resume(Box::new(suspended))
            }
            (None, Some(target)) => Mode::Control(target),
            (None, None) => Mode::Task,
        };
        let start = ChatStart {
            chat_id: chat.id,
            run_id,
            project: project.name.clone(),
            project_id: project.id,
            model: agent.meta.name.clone(),
            created: chrono::Utc::now().timestamp(),
            request: request.clone(),
            handle: handle.clone(),
        };
        let agent = introduce(&agent, &user);
        let context = Arc::new(RunContext::new(
            self.clone(),
            handle.clone(),
            caller,
            user,
            agent,
            project,
            chat,
            settings,
            request,
            trace,
            pending,
        ));
        let app = self.clone();
        tokio::spawn(async move {
            // A panic must not leave subscribers waiting forever.
            if tokio::spawn(execute::drive(context, mode)).await.is_err() {
                app.runs.remove(run_id);
                handle.events.push(RunEvent::Failed(execute::crashed()));
                let _ = app
                    .store
                    .finish_run(run_id, "failed", None, Some("internal"), Some("panic"), Default::default(), true)
                    .await;
            }
        });
        Ok(start)
    }
}
