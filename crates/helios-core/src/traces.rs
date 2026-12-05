//! Reading traces (docs/OBSERVABILITY.md §5).

use chrono::{DateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::Helios;
use crate::error::{Error, Result};
use crate::store::runs::RunRow;
use crate::store::traces::{RunFilter, RunListRow};

#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct TraceQuery {
    pub user_fp: Option<String>,
    pub project: Option<String>,
    pub chat_id: Option<Uuid>,
    /// Agent id or name.
    pub agent: Option<String>,
    pub status: Option<String>,
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
    /// Matches chat title, Agent, project or run id.
    pub q: Option<String>,
    /// 1–200, default 50.
    pub limit: Option<i64>,
    /// `next_cursor` of the previous page.
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct TraceSummary {
    pub run_id: Uuid,
    pub chat_id: Uuid,
    pub chat_title: String,
    pub project: String,
    pub user_fp: String,
    pub agent_id: String,
    pub agent_name: String,
    pub status: String,
    pub complexity: Option<String>,
    /// The planner's confidence.
    pub confidence: Option<String>,
    pub agents: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub duration_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct TracePage {
    pub items: Vec<TraceSummary>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct RunView {
    pub run_id: Uuid,
    pub chat_id: Uuid,
    pub project: String,
    pub user_fp: String,
    pub agent_id: String,
    pub agent_name: String,
    pub status: String,
    pub complexity: Option<String>,
    #[schema(value_type = Option<Object>)]
    pub plan: Option<Value>,
    #[schema(value_type = Option<Object>)]
    pub aggregate: Option<Value>,
    pub final_text: Option<String>,
    pub error_code: Option<String>,
    pub error: Option<String>,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AgentTrace {
    pub id: Uuid,
    pub step: i32,
    pub role: String,
    pub status: String,
    pub model: Option<String>,
    pub allowed_tools: Vec<String>,
    pub wait_for_agent: Vec<i32>,
    pub blocks_task_completion: bool,
    pub output: Option<String>,
    pub error: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CallTrace {
    pub id: Uuid,
    pub run_agent_id: Option<Uuid>,
    pub provider: String,
    pub model: String,
    pub purpose: String,
    pub prompt_tokens: i32,
    pub completion_tokens: i32,
    pub ttft_ms: Option<i32>,
    pub latency_ms: i32,
    pub tokens_per_sec: Option<f32>,
    pub status: String,
    pub error: Option<String>,
    pub started_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ToolTrace {
    pub id: Uuid,
    pub llm_call_id: Option<Uuid>,
    pub run_agent_id: Option<Uuid>,
    pub source: String,
    pub name: String,
    #[schema(value_type = Object)]
    pub arguments: Value,
    pub result_preview: Option<String>,
    pub latency_ms: i32,
    pub status: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct TraceEvent {
    pub id: i64,
    pub span_id: String,
    pub parent_span_id: Option<String>,
    pub kind: String,
    #[schema(value_type = Object)]
    pub payload: Value,
    pub ts: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct TraceDetail {
    pub run: RunView,
    pub chat_title: String,
    /// The run is still working; poll `/events?after=`.
    pub active: bool,
    pub agents: Vec<AgentTrace>,
    pub llm_calls: Vec<CallTrace>,
    pub tool_calls: Vec<ToolTrace>,
    pub events: Vec<TraceEvent>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct EventPage {
    pub status: String,
    pub active: bool,
    pub events: Vec<TraceEvent>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ChatMessage {
    pub seq: i32,
    pub role: String,
    #[schema(value_type = Object)]
    pub content: Value,
    #[schema(value_type = Option<Object>)]
    pub tool_calls: Option<Value>,
    pub run_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ChatDetail {
    pub chat_id: Uuid,
    pub title: String,
    pub project: String,
    pub user_fp: String,
    pub agent_name: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub messages: Vec<ChatMessage>,
    pub runs: Vec<RunView>,
}

impl From<crate::store::traces::CallListRow> for CallTrace {
    fn from(c: crate::store::traces::CallListRow) -> Self {
        Self {
            id: c.id,
            run_agent_id: c.run_agent_id,
            provider: c.provider_name,
            model: c.model_name,
            purpose: c.purpose,
            prompt_tokens: c.prompt_tokens,
            completion_tokens: c.completion_tokens,
            ttft_ms: c.ttft_ms,
            latency_ms: c.latency_ms,
            tokens_per_sec: c.tokens_per_sec,
            status: c.status,
            error: c.error,
            started_at: c.started_at,
        }
    }
}

fn run_view(r: RunRow, project: &str) -> RunView {
    RunView {
        run_id: r.id,
        chat_id: r.chat_id,
        project: project.to_string(),
        user_fp: r.user_fp,
        agent_id: r.agent_id,
        agent_name: r.agent_name,
        status: r.status,
        complexity: r.complexity,
        plan: r.plan.map(|j| j.0),
        aggregate: r.aggregate.map(|j| j.0),
        final_text: r.final_text,
        error_code: r.error_code,
        error: r.error,
        prompt_tokens: r.prompt_tokens,
        completion_tokens: r.completion_tokens,
        started_at: r.started_at,
        finished_at: r.finished_at,
    }
}

fn summary(r: RunListRow) -> TraceSummary {
    TraceSummary {
        duration_ms: r.finished_at.map(|end| (end - r.started_at).num_milliseconds()),
        run_id: r.id,
        chat_id: r.chat_id,
        chat_title: r.chat_title,
        project: r.project,
        user_fp: r.user_fp,
        agent_id: r.agent_id,
        agent_name: r.agent_name,
        status: r.status,
        complexity: r.complexity,
        confidence: r.confidence,
        agents: r.agents,
        prompt_tokens: r.prompt_tokens,
        completion_tokens: r.completion_tokens,
        started_at: r.started_at,
        finished_at: r.finished_at,
    }
}

fn encode_cursor(started_at: DateTime<Utc>, id: Uuid) -> String {
    format!("{}_{id}", started_at.timestamp_micros())
}

fn decode_cursor(cursor: &str) -> Result<(DateTime<Utc>, Uuid)> {
    cursor
        .split_once('_')
        .and_then(|(micros, id)| {
            Some((Utc.timestamp_micros(micros.parse().ok()?).single()?, Uuid::parse_str(id).ok()?))
        })
        .ok_or_else(|| Error::InvalidInput("invalid cursor".into()))
}

impl Helios {
    /// Runs, newest first.
    pub async fn traces(&self, query: TraceQuery) -> Result<TracePage> {
        let limit = query.limit.unwrap_or(50).clamp(1, 200);
        let text = |v: Option<String>| v.map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let filter = RunFilter {
            user_fp: text(query.user_fp),
            project: text(query.project),
            chat_id: query.chat_id,
            agent: text(query.agent),
            status: text(query.status),
            from: query.from,
            to: query.to,
            query: text(query.q),
            before: query.cursor.as_deref().map(decode_cursor).transpose()?,
            limit: limit + 1,
        };
        let mut rows = self.store.run_list(&filter).await?;
        let more = rows.len() as i64 > limit;
        rows.truncate(limit as usize);
        let next_cursor = rows.last().filter(|_| more).map(|r| encode_cursor(r.started_at, r.id));
        Ok(TracePage { items: rows.into_iter().map(summary).collect(), next_cursor })
    }

    pub(crate) async fn run_row(&self, run_id: Uuid) -> Result<RunRow> {
        self.store.run(run_id).await?.ok_or_else(|| Error::NotFound(format!("run {run_id} not found")))
    }

    async fn events_after(&self, run_id: Uuid, after: i64) -> Result<Vec<TraceEvent>> {
        Ok(self
            .store
            .events(run_id, after)
            .await?
            .into_iter()
            .map(|e| TraceEvent {
                id: e.id,
                span_id: e.span_id,
                parent_span_id: e.parent_span_id,
                kind: e.kind,
                payload: e.payload.0,
                ts: e.ts,
            })
            .collect())
    }

    /// Everything the run detail page needs.
    pub async fn trace(&self, run_id: Uuid) -> Result<TraceDetail> {
        // Show what is still queued.
        self.tracer.flush().await;
        let run = self.run_row(run_id).await?;
        let project = self.store.project_name(run.project_id).await?.unwrap_or_default();
        let chat_title = self.store.chat(run.chat_id).await?.map(|c| c.title).unwrap_or_default();
        let agents = self.store.run_agents(run_id).await?.into_iter().map(|a| AgentTrace {
            id: a.id,
            step: a.step,
            role: a.role,
            status: a.status,
            model: a.model_name,
            allowed_tools: a.allowed_tools,
            wait_for_agent: a.wait_for,
            blocks_task_completion: a.blocks,
            output: a.output,
            error: a.error,
            started_at: a.started_at,
            finished_at: a.finished_at,
        });
        let llm_calls = self.store.run_calls(run_id).await?.into_iter().map(CallTrace::from);
        let tool_calls = self.store.run_tool_calls(run_id).await?.into_iter().map(|t| ToolTrace {
            id: t.id,
            llm_call_id: t.llm_call_id,
            run_agent_id: t.run_agent_id,
            source: t.source,
            name: t.name,
            arguments: t.arguments.0,
            result_preview: t.result_preview,
            latency_ms: t.latency_ms,
            status: t.status,
            created_at: t.created_at,
        });
        let agents = agents.collect();
        let llm_calls = llm_calls.collect();
        let tool_calls = tool_calls.collect();
        Ok(TraceDetail {
            run: run_view(run, &project),
            chat_title,
            active: self.runs.get(run_id).is_some(),
            agents,
            llm_calls,
            tool_calls,
            events: self.events_after(run_id, 0).await?,
        })
    }

    /// Events newer than `after`, for polling a live run.
    pub async fn trace_events(&self, run_id: Uuid, after: i64) -> Result<EventPage> {
        self.tracer.flush().await;
        let active = self.runs.get(run_id).is_some();
        let run = self.run_row(run_id).await?;
        Ok(EventPage { status: run.status, active, events: self.events_after(run_id, after).await? })
    }

    /// A chat's transcript and its runs.
    pub async fn chat_detail(&self, chat_id: Uuid) -> Result<ChatDetail> {
        let chat =
            self.store.chat(chat_id).await?.ok_or_else(|| Error::ChatNotFound(format!("chat {chat_id} not found")))?;
        let project = self.store.project_name(chat.project_id).await?.unwrap_or_default();
        let messages = self
            .store
            .messages(chat_id)
            .await?
            .into_iter()
            .map(|m| ChatMessage {
                seq: m.seq,
                role: m.role,
                content: m.content.0,
                tool_calls: m.tool_calls.map(|j| j.0),
                run_id: m.run_id,
                created_at: m.created_at,
            })
            .collect();
        let runs = self.store.chat_runs(&chat).await?.into_iter().map(|r| run_view(r, &project)).collect();
        Ok(ChatDetail {
            chat_id: chat.id,
            title: chat.title,
            project,
            user_fp: chat.user_fp,
            agent_name: chat.agent_name,
            created_at: chat.created_at,
            updated_at: chat.updated_at,
            messages,
            runs,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_round_trip() {
        let at = Utc.timestamp_micros(1_764_806_400_123_456).single().unwrap();
        let id = Uuid::new_v4();
        assert_eq!(decode_cursor(&encode_cursor(at, id)).unwrap(), (at, id));
        assert!(decode_cursor("nonsense").is_err());
    }
}
