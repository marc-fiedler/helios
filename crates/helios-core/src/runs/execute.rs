//! The life of a run: plan, execute, then persist and announce the result.

use crate::media::MediaKind;
use crate::memory::decode_picture;
use crate::store::chats::StoredPicture;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::time::Instant;
use tracing::Instrument;

use super::RunStatus;
use super::context::RunContext;
use super::events::{RunEvent, RunSummary};
use super::manager::RunHandle;
use super::suspend::{Stage, Suspended};
use crate::chat::request::message_hash;
use crate::error::{Error, Result};
use crate::memory::Snippet;
use crate::orchestrator::plan::{Complexity, Plan};
use crate::providers::{FinishReason, Message, ToolCallRequest};
use crate::store::chats::NewMessage;

/// What a successfully ended run produced. The text itself is in the event log.
pub struct Outcome {
    pub status: RunStatus,
    pub complexity: Option<String>,
    pub finish_reason: FinishReason,
    pub tool_calls: Vec<ToolCallRequest>,
    /// Set when the run waits for client tool results.
    pub suspend: Option<Suspended>,
}

/// Record the accepted plan and create its agent rows; returns their ids in plan order.
async fn accept(run: &RunContext, plan: &Plan) -> Result<Vec<uuid::Uuid>> {
    let json = serde_json::to_value(plan).map_err(|e| Error::Internal(e.to_string()))?;
    let json = run.trace.redactor.value(json);
    run.app.store.set_run_plan(run.run_id(), plan.complexity.as_str(), &json).await?;
    run.trace.decision(
        "plan_accepted",
        json!({
            "complexity": plan.complexity.as_str(),
            "confidence": plan.confidence,
            "reasoning": plan.reasoning,
            "agents": plan.agents.iter().map(|a| json!({
                "step": a.step, "role": a.role, "wait_for_agent": a.wait_for_agent,
                "tools": a.allowed_tools, "uncensored": a.requires_uncensored,
                "solver_purpose": a.solver_purpose, "solver_complexity": a.solver_complexity,
            })).collect::<Vec<_>>(),
        }),
    );
    let mut ids = Vec::with_capacity(plan.agents.len());
    for agent in &plan.agents {
        let wait: Vec<i32> = agent.wait_for_agent.iter().map(|s| *s as i32).collect();
        ids.push(
            run.app
                .store
                .insert_run_agent(
                    run.run_id(),
                    agent.step as i32,
                    &agent.role,
                    &agent.allowed_tools,
                    &wait,
                    agent.blocks_task_completion,
                )
                .await?,
        );
    }
    Ok(ids)
}

/// Grace after the run deadline for a summary of partial results.
const SYNTHESIS_GRACE: Duration = Duration::from_secs(120);

fn out_of_time() -> Error {
    Error::Timeout("the run reached its time limit".into())
}

async fn orchestrate(run: &RunContext, deadline: Instant) -> Result<Outcome> {
    let planning = async {
        let memory: Vec<Snippet> = run.recall().await;
        run.status(RunStatus::Planning).await;
        let plan = run.plan(&memory).await?;
        Ok::<_, Error>((memory, plan))
    };
    let (memory, plan) = tokio::time::timeout_at(deadline, planning).await.map_err(|_| out_of_time())??;
    let agent_ids = accept(run, &plan).await?;
    run.handle.plan_agents(plan.agents.iter().map(|a| (a.step, a.role.clone())));
    // Fail before any agent starts, not halfway through a schedule.
    for agent in &plan.agents {
        run.candidates(agent).await?;
    }
    if plan.complexity == Complexity::Simple && run.answers_itself(&plan.agents[0]).await? {
        let single = run.simple(&plan, agent_ids[0], &memory);
        let limit = deadline.min(Instant::now() + run.app.config.agent_timeout);
        return tokio::time::timeout_at(limit, single).await.map_err(|_| out_of_time())?;
    }
    run.delegate(&plan, &agent_ids, &memory, deadline).await
}

/// Continue a run whose client sent the tool results it was waiting for.
async fn resume(run: &RunContext, suspended: Suspended, deadline: Instant) -> Result<Outcome> {
    run.add_earlier_usage(suspended.usage.clone());
    let messages = run.resumed_messages(&suspended);
    let work = async {
        match &suspended.stage {
            Stage::Simple { agent_id, agent } => {
                run.simple_call(agent, *agent_id, messages, &suspended.complexity, "resumed").await
            }
            Stage::Synthesis { completed_with_errors } => {
                run.synthesise(messages, *completed_with_errors, &suspended.complexity).await
            }
        }
    };
    tokio::time::timeout_at(deadline.min(Instant::now() + run.app.config.agent_timeout), work)
        .await
        .map_err(|_| out_of_time())?
}

/// What a run task does.
pub enum Mode {
    /// Plan and execute a new request.
    Task,
    /// Answer about the run that is working on the chat.
    Control(Arc<RunHandle>),
    /// Continue after client tool results.
    Resume(Box<Suspended>),
}

/// Store the assistant turn the client saw.
async fn persist_answer(run: &RunContext, text: &str, tool_calls: &[ToolCallRequest]) -> Result<()> {
    let message = Message { tool_calls: tool_calls.to_vec(), ..Message::assistant(text) };
    let redactor = &run.trace.redactor;
    // Memory needs the pictures the client was shown; the text does not hold them.
    let pictures = if run.app.config.features.memory {
        let delivered = run.handle.events.delivered_media();
        delivered
            .iter()
            .filter(|m| m.kind == MediaKind::Image)
            .filter_map(|m| decode_picture(&m.url))
            .map(|(content_type, data)| StoredPicture { content_type, data })
            .collect()
    } else {
        Vec::new()
    };
    let new = NewMessage {
        pictures,
        role: "assistant",
        content: Value::String(redactor.text(text)),
        tool_calls: (!tool_calls.is_empty())
            .then(|| redactor.value(serde_json::to_value(tool_calls).unwrap_or(Value::Null))),
        tool_call_id: None,
        content_hash: message_hash(&message),
    };
    run.app.store.write_messages(run.chat.id, run.run_id(), None, &[new]).await
}

pub async fn drive(run: Arc<RunContext>, mode: Mode) {
    let span = tracing::info_span!(
        "run",
        run_id = %run.run_id(),
        chat_id = %run.chat.id,
        project = %run.project.name,
        user_fp = %run.caller.user_fp,
        agent = %run.agent.meta.name,
    );
    async {
        tracing::info!("run started");
        let deadline = Instant::now() + run.app.config.run_timeout;
        let work = async {
            match mode {
                Mode::Task => orchestrate(&run, deadline).await,
                Mode::Control(target) => run.control_turn(&target).await,
                Mode::Resume(suspended) => resume(&run, *suspended, deadline).await,
            }
        };
        let mut result =
            tokio::time::timeout_at(deadline + SYNTHESIS_GRACE, work).await.unwrap_or_else(|_| Err(out_of_time()));
        if run.cancel().is_cancelled() {
            // A stop is not a failure: end the answer and say so.
            let separator = if run.handle.events.text().is_empty() { "" } else { "\n\n" };
            let interrupted = run.handle.interrupted.load(Ordering::SeqCst);
            let note = if interrupted {
                "_Helios is shutting down; this task was interrupted._"
            } else {
                "_Stopped at your request._"
            };
            run.handle.events.push(RunEvent::Delta(format!("{separator}{note}")));
            result = Ok(Outcome {
                status: if interrupted { RunStatus::Interrupted } else { RunStatus::Cancelled },
                complexity: None,
                finish_reason: FinishReason::Stop,
                tool_calls: Vec::new(),
                suspend: None,
            });
        }
        // A suspended run's agent is still at work.
        let waiting = matches!(&result, Ok(o) if o.suspend.is_some());
        if !waiting && let Err(e) = run.app.store.close_open_agents(run.run_id()).await {
            tracing::warn!(error = %e, "could not close the run's agents");
        }
        run.mcp.close();
        finish(&run, result).await;
    }
    .instrument(span)
    .await;
}

async fn finish(run: &RunContext, result: Result<Outcome>) {
    let usage = run.usage();
    let total = usage.total();
    let text = run.handle.events.text();
    // What is stored; the client already has the original.
    let stored = run.trace.redactor.text(&text);
    let store = &run.app.store;
    let event = match result {
        Ok(mut outcome) => {
            if let Some(suspended) = outcome.suspend.as_mut() {
                outcome.status = RunStatus::AwaitingClientTool;
                suspended.usage = usage.clone();
                run.trace.event(
                    "client_tool.requested",
                    json!({
                        "tool_call_ids": suspended.tool_call_ids,
                        "names": outcome.tool_calls.iter().map(|c| c.function.name.as_str()).collect::<Vec<_>>(),
                    }),
                );
                let state = run.trace.redactor.value(serde_json::to_value(&suspended).unwrap_or(Value::Null));
                if let Err(e) = store.suspend_run(run.run_id(), &state).await {
                    tracing::error!(error = %e, "could not suspend the run");
                }
            }
            if let Err(e) = persist_answer(run, &text, &outcome.tool_calls).await {
                tracing::error!(error = %e, "could not store the answer");
            }
            run.app.remember(run.chat.id, run.trace.clone());
            run.handle.set_status(outcome.status);
            // Until a client confirms the end, a task's answer counts as undelivered.
            let task = !run.handle.control
                && matches!(outcome.status, RunStatus::Completed | RunStatus::CompletedWithErrors)
                && outcome.tool_calls.is_empty();
            let ended = outcome.suspend.is_none();
            if let Err(e) =
                store.finish_run(run.run_id(), outcome.status.as_str(), Some(&stored), None, None, total, ended).await
            {
                tracing::error!(error = %e, "could not record the end of the run");
            }
            if task && let Err(e) = store.set_pending(run.chat.id, run.run_id()).await {
                tracing::error!(error = %e, "could not mark the answer as undelivered");
            }
            if !outcome.tool_calls.is_empty() {
                run.handle.events.push(RunEvent::ToolCalls(outcome.tool_calls));
            }
            RunEvent::Finished(RunSummary {
                status: outcome.status,
                complexity: outcome.complexity,
                finish_reason: outcome.finish_reason,
                usage,
            })
        }
        Err(error) => {
            tracing::warn!(run_id = %run.run_id(), error = %error, "run failed");
            run.handle.set_status(RunStatus::Failed);
            let message = run.trace.redactor.text(&error.to_string());
            let record = store.finish_run(
                run.run_id(),
                RunStatus::Failed.as_str(),
                (!stored.is_empty()).then_some(stored.as_str()),
                Some(error.code()),
                Some(&message),
                total,
                true,
            );
            if let Err(e) = record.await {
                tracing::error!(error = %e, "could not record the failed run");
            }
            // The earlier answer did not get through after all.
            if let Some(earlier) = run.delivers
                && let Err(e) = store.set_pending(run.chat.id, earlier).await
            {
                tracing::error!(error = %e, "could not restore the undelivered answer");
            }
            RunEvent::Failed(error)
        }
    };
    let status = run.handle.status();
    if let RunEvent::Failed(error) = &event {
        run.trace.event("error", json!({ "code": error.code(), "message": error.to_string(), "where": "run" }));
    }
    run.trace.event(
        "run.finished",
        json!({
            "status": status.as_str(),
            "usage": run.usage(),
            "prompt_tokens": total.prompt_tokens,
            "completion_tokens": total.completion_tokens,
            "duration_ms": run.handle.started.elapsed().as_millis() as u64,
        }),
    );
    tracing::info!(status = status.as_str(), tokens = total.total(), "run finished");
    // The trace is complete once the client learns that the run is over.
    run.app.tracer.flush().await;
    // Deregister first: a client reacting to the final event must find the chat free.
    run.app.runs.remove(run.run_id());
    run.handle.events.push(event);
}

/// Reported when the task of a run panicked.
pub(crate) fn crashed() -> Error {
    Error::Internal("the run stopped unexpectedly".into())
}
