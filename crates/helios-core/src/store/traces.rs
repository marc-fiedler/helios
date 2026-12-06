//! Trace events and the queries of the Traces page.

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::FromRow;
use sqlx::types::Json;
use uuid::Uuid;

use super::Store;
use super::chats::ChatRow;
use super::runs::RunRow;
use crate::error::Result;

#[derive(Debug, Clone)]
pub struct NewEvent {
    pub run_id: Uuid,
    pub chat_id: Uuid,
    pub project_id: Uuid,
    pub user_fp: String,
    pub span_id: String,
    pub parent_span_id: Option<String>,
    pub kind: String,
    pub payload: Value,
    pub ts: DateTime<Utc>,
}

#[derive(Debug, Clone, FromRow)]
pub struct EventRow {
    pub id: i64,
    pub span_id: String,
    pub parent_span_id: Option<String>,
    pub kind: String,
    pub payload: Json<Value>,
    pub ts: DateTime<Utc>,
}

#[derive(Debug, Clone, FromRow)]
pub struct RunListRow {
    pub id: Uuid,
    pub chat_id: Uuid,
    pub chat_title: String,
    pub project: String,
    pub user_fp: String,
    pub agent_id: String,
    pub agent_name: String,
    pub status: String,
    pub complexity: Option<String>,
    pub confidence: Option<String>,
    pub agents: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default)]
pub struct RunFilter {
    pub user_fp: Option<String>,
    pub project: Option<String>,
    pub chat_id: Option<Uuid>,
    pub agent: Option<String>,
    pub status: Option<String>,
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
    /// Matches chat title, Agent, project or run id.
    pub query: Option<String>,
    /// Only runs strictly older than this `(started_at, id)`.
    pub before: Option<(DateTime<Utc>, Uuid)>,
    pub limit: i64,
}

#[derive(Debug, Clone, FromRow)]
pub struct AgentRunRow {
    pub id: Uuid,
    pub step: i32,
    pub role: String,
    pub status: String,
    pub model_name: Option<String>,
    pub allowed_tools: Vec<String>,
    pub wait_for: Vec<i32>,
    pub blocks: bool,
    pub output: Option<String>,
    pub error: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, FromRow)]
pub struct CallListRow {
    pub id: Uuid,
    pub run_agent_id: Option<Uuid>,
    pub provider_name: String,
    pub model_name: String,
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

#[derive(Debug, Clone, FromRow)]
pub struct ToolCallRow {
    pub id: Uuid,
    pub llm_call_id: Option<Uuid>,
    pub run_agent_id: Option<Uuid>,
    pub source: String,
    pub name: String,
    pub arguments: Json<Value>,
    pub result_preview: Option<String>,
    pub latency_ms: i32,
    pub status: String,
    pub created_at: DateTime<Utc>,
}

/// `%` and `_` are literal characters in what a user types.
fn like(query: &str) -> String {
    format!("%{}%", query.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"))
}

impl Store {
    pub async fn insert_events(&self, events: &[NewEvent]) -> Result<()> {
        let mut tx = self.pool().begin().await?;
        for e in events {
            // Nothing is written for a conversation that was deleted meanwhile. The key-share lock
            // makes a concurrent deletion wait for this batch and then remove it.
            sqlx::query(
                "INSERT INTO trace_events (run_id, chat_id, project_id, user_fp, span_id, parent_span_id, kind, \
                 payload, ts) SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9 FROM chats WHERE id = $2 FOR KEY SHARE",
            )
            .bind(e.run_id)
            .bind(e.chat_id)
            .bind(e.project_id)
            .bind(&e.user_fp)
            .bind(&e.span_id)
            .bind(&e.parent_span_id)
            .bind(&e.kind)
            // PostgreSQL's jsonb cannot hold NUL characters.
            .bind(Json(strip_nul(&e.payload)))
            .bind(e.ts)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn events(&self, run_id: Uuid, after: i64) -> Result<Vec<EventRow>> {
        Ok(sqlx::query_as(
            "SELECT id, span_id, parent_span_id, kind, payload, ts FROM trace_events \
             WHERE run_id = $1 AND id > $2 ORDER BY id LIMIT 5000",
        )
        .bind(run_id)
        .bind(after)
        .fetch_all(self.pool())
        .await?)
    }

    pub async fn run_list(&self, f: &RunFilter) -> Result<Vec<RunListRow>> {
        Ok(sqlx::query_as(
            "SELECT r.id, r.chat_id, c.title AS chat_title, p.name AS project, r.user_fp, r.agent_id, r.agent_name, \
             r.status, r.complexity, r.plan->>'confidence' AS confidence, \
             (SELECT count(*) FROM run_agents a WHERE a.run_id = r.id) AS agents, \
             r.prompt_tokens, r.completion_tokens, r.started_at, r.finished_at \
             FROM runs r JOIN chats c ON c.id = r.chat_id JOIN projects p ON p.id = r.project_id \
             WHERE ($1::text IS NULL OR r.user_fp = $1) \
             AND ($2::text IS NULL OR lower(p.name) = lower($2)) \
             AND ($3::uuid IS NULL OR r.chat_id = $3) \
             AND ($4::text IS NULL OR r.agent_id = $4 OR lower(r.agent_name) = lower($4)) \
             AND ($5::text IS NULL OR r.status = $5) \
             AND ($6::timestamptz IS NULL OR r.started_at >= $6) \
             AND ($7::timestamptz IS NULL OR r.started_at <= $7) \
             AND ($8::text IS NULL OR c.title ILIKE $8 OR r.agent_name ILIKE $8 OR p.name ILIKE $8 \
                  OR r.id::text ILIKE $8) \
             AND ($9::timestamptz IS NULL OR (r.started_at, r.id) < ($9, $10)) \
             ORDER BY r.started_at DESC, r.id DESC LIMIT $11",
        )
        .bind(&f.user_fp)
        .bind(&f.project)
        .bind(f.chat_id)
        .bind(&f.agent)
        .bind(&f.status)
        .bind(f.from)
        .bind(f.to)
        .bind(f.query.as_deref().map(like))
        .bind(f.before.map(|b| b.0))
        .bind(f.before.map(|b| b.1))
        .bind(f.limit)
        .fetch_all(self.pool())
        .await?)
    }

    pub async fn run_agents(&self, run_id: Uuid) -> Result<Vec<AgentRunRow>> {
        Ok(sqlx::query_as(
            "SELECT id, step, role, status, model_name, allowed_tools, wait_for, blocks, output, error, started_at, \
             finished_at FROM run_agents WHERE run_id = $1 ORDER BY step",
        )
        .bind(run_id)
        .fetch_all(self.pool())
        .await?)
    }

    pub async fn run_calls(&self, run_id: Uuid) -> Result<Vec<CallListRow>> {
        Ok(sqlx::query_as(
            "SELECT id, run_agent_id, provider_name, model_name, purpose, prompt_tokens, completion_tokens, ttft_ms, \
             latency_ms, tokens_per_sec, status, error, started_at FROM llm_calls WHERE run_id = $1 \
             ORDER BY started_at, id",
        )
        .bind(run_id)
        .fetch_all(self.pool())
        .await?)
    }

    pub async fn run_tool_calls(&self, run_id: Uuid) -> Result<Vec<ToolCallRow>> {
        Ok(sqlx::query_as(
            "SELECT id, llm_call_id, run_agent_id, source, name, arguments, result_preview, latency_ms, status, \
             created_at FROM tool_calls WHERE run_id = $1 ORDER BY created_at, id",
        )
        .bind(run_id)
        .fetch_all(self.pool())
        .await?)
    }

    pub async fn project_name(&self, id: Uuid) -> Result<Option<String>> {
        Ok(sqlx::query_scalar("SELECT name FROM projects WHERE id = $1").bind(id).fetch_optional(self.pool()).await?)
    }

    pub async fn chat_runs(&self, chat: &ChatRow) -> Result<Vec<RunRow>> {
        Ok(sqlx::query_as(
            "SELECT id, chat_id, project_id, user_fp, agent_id, agent_name, status, complexity, plan, aggregate, \
             suspended, final_text, error_code, error, prompt_tokens, completion_tokens, started_at, finished_at \
             FROM runs WHERE chat_id = $1 ORDER BY started_at, id",
        )
        .bind(chat.id)
        .fetch_all(self.pool())
        .await?)
    }
}

fn strip_nul(value: &Value) -> Value {
    match value {
        Value::String(s) if s.contains('\0') => Value::String(s.replace('\0', "")),
        Value::Array(items) => Value::Array(items.iter().map(strip_nul).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.replace('\0', ""), strip_nul(v))).collect()),
        other => other.clone(),
    }
}
