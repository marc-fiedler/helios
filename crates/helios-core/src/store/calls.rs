//! `llm_calls`, `tool_calls` and quota snapshots.

use chrono::{DateTime, Utc};
use uuid::Uuid;

use super::Store;
use crate::error::Result;
use crate::orchestrator::activity::ModelHistory;
use crate::providers::QuotaSnapshot;

#[derive(Debug, Clone)]
pub struct LlmCallRow {
    pub id: Uuid,
    pub run_id: Option<Uuid>,
    pub run_agent_id: Option<Uuid>,
    pub provider_id: Uuid,
    pub model_id: Option<Uuid>,
    pub provider_name: String,
    pub model_name: String,
    pub purpose: String,
    pub prompt_tokens: i32,
    pub completion_tokens: i32,
    pub cached_tokens: i32,
    pub ttft_ms: Option<i32>,
    pub latency_ms: i32,
    pub tokens_per_sec: Option<f32>,
    pub status: String,
    pub error: Option<String>,
    pub started_at: DateTime<Utc>,
    pub cli_version: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct QuotaRow {
    pub provider_id: Uuid,
    pub taken_at: DateTime<Utc>,
    pub session_used_pct: Option<f32>,
    pub session_resets_at: Option<DateTime<Utc>>,
    pub weekly_used_pct: Option<f32>,
    pub weekly_resets_at: Option<DateTime<Utc>>,
    pub credits_remaining: Option<f64>,
    pub billing_mode: Option<String>,
}

impl QuotaRow {
    pub fn snapshot(&self) -> QuotaSnapshot {
        QuotaSnapshot {
            session_used_pct: self.session_used_pct,
            session_resets_at: self.session_resets_at,
            weekly_used_pct: self.weekly_used_pct,
            weekly_resets_at: self.weekly_resets_at,
            credits_remaining: self.credits_remaining,
            billing_mode: self.billing_mode.clone(),
        }
    }
}

pub struct NewToolCall<'a> {
    pub llm_call_id: Option<Uuid>,
    pub run_id: Uuid,
    pub run_agent_id: Option<Uuid>,
    /// `builtin`, `mcp` or `client`.
    pub source: &'static str,
    pub name: &'a str,
    pub arguments: &'a serde_json::Value,
    pub result_preview: Option<&'a str>,
    pub latency_ms: i32,
    pub status: &'static str,
}

impl Store {
    /// How each configured model has done so far.
    pub async fn model_history(&self) -> Result<Vec<ModelHistory>> {
        Ok(sqlx::query_as(
            "SELECT model_id, max(started_at) FILTER (WHERE status = 'ok') AS last_success, \
             count(*) FILTER (WHERE status = 'ok') AS successes, \
             count(*) FILTER (WHERE status IN ('error', 'rate_limited')) AS errors \
             FROM llm_calls WHERE model_id IS NOT NULL GROUP BY model_id",
        )
        .fetch_all(self.pool())
        .await?)
    }

    /// The provider and model references become NULL if they were deleted meanwhile.
    pub async fn insert_llm_call(&self, c: &LlmCallRow) -> Result<()> {
        sqlx::query(
            "INSERT INTO llm_calls (id, run_id, run_agent_id, provider_id, model_id, provider_name, model_name, \
             purpose, prompt_tokens, completion_tokens, cached_tokens, ttft_ms, latency_ms, tokens_per_sec, status, \
             error, started_at, cli_version) \
             VALUES ($1, $2, $3, (SELECT id FROM providers WHERE id = $4), \
             (SELECT id FROM provider_models WHERE id = $5), $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18)",
        )
        .bind(c.id)
        .bind(c.run_id)
        .bind(c.run_agent_id)
        .bind(c.provider_id)
        .bind(c.model_id)
        .bind(&c.provider_name)
        .bind(&c.model_name)
        .bind(&c.purpose)
        .bind(c.prompt_tokens)
        .bind(c.completion_tokens)
        .bind(c.cached_tokens)
        .bind(c.ttft_ms)
        .bind(c.latency_ms)
        .bind(c.tokens_per_sec)
        .bind(&c.status)
        .bind(&c.error)
        .bind(c.started_at)
        .bind(&c.cli_version)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    pub async fn latest_quota(&self, provider_id: Uuid) -> Result<Option<QuotaRow>> {
        Ok(sqlx::query_as(
            "SELECT provider_id, taken_at, session_used_pct, session_resets_at, weekly_used_pct, weekly_resets_at, \
             credits_remaining, billing_mode FROM quota_snapshots WHERE provider_id = $1 ORDER BY taken_at DESC LIMIT 1",
        )
        .bind(provider_id)
        .fetch_optional(self.pool())
        .await?)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn insert_tool_call(&self, c: &NewToolCall<'_>) -> Result<()> {
        sqlx::query(
            "INSERT INTO tool_calls (id, llm_call_id, run_id, run_agent_id, source, name, arguments, result_preview, \
             latency_ms, status) VALUES ($1, (SELECT id FROM llm_calls WHERE id = $2), $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(Uuid::now_v7())
        .bind(c.llm_call_id)
        .bind(c.run_id)
        .bind(c.run_agent_id)
        .bind(c.source)
        .bind(c.name)
        .bind(super::clean_json(&c.arguments))
        .bind(c.result_preview)
        .bind(c.latency_ms)
        .bind(c.status)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    pub async fn insert_quota(&self, provider_id: Uuid, q: &QuotaSnapshot) -> Result<()> {
        sqlx::query(
            "INSERT INTO quota_snapshots (provider_id, session_used_pct, session_resets_at, weekly_used_pct, \
             weekly_resets_at, credits_remaining, raw, billing_mode) \
             SELECT id, $2, $3, $4, $5, $6, $7, $8 FROM providers WHERE id = $1",
        )
        .bind(provider_id)
        .bind(q.session_used_pct)
        .bind(q.session_resets_at)
        .bind(q.weekly_used_pct)
        .bind(q.weekly_resets_at)
        .bind(q.credits_remaining)
        .bind(sqlx::types::Json(q))
        .bind(&q.billing_mode)
        .execute(self.pool())
        .await?;
        Ok(())
    }
}

impl Store {
    /// Rows older than `days`; returns how many were deleted.
    pub async fn delete_expired(&self, days: i32) -> Result<u64> {
        let mut deleted = 0;
        for sql in [
            "DELETE FROM trace_events WHERE ts < now() - make_interval(days => $1)",
            "DELETE FROM tool_calls WHERE created_at < now() - make_interval(days => $1)",
            "DELETE FROM llm_calls WHERE started_at < now() - make_interval(days => $1)",
            // The newest snapshot of each provider is kept: it is what the card shows.
            "DELETE FROM quota_snapshots q WHERE q.taken_at < now() - make_interval(days => $1) AND EXISTS \
             (SELECT 1 FROM quota_snapshots n WHERE n.provider_id = q.provider_id AND n.taken_at > q.taken_at)",
        ] {
            deleted += sqlx::query(sql).bind(days).execute(self.pool()).await?.rows_affected();
        }
        Ok(deleted)
    }

    /// Delete every finished run with its agents, model and tool calls and trace events. Runs that
    /// are still needed stay: working (`active` or unfinished), waiting for client tool results, or
    /// holding an answer its chat has not received. Returns (runs deleted, events deleted, runs kept).
    pub async fn purge_traces(&self, active: &[Uuid]) -> Result<(u64, u64, i64)> {
        let mut tx = self.pool().begin().await?;
        let runs = sqlx::query(
            "DELETE FROM runs r WHERE r.finished_at IS NOT NULL AND r.status <> 'awaiting_client_tool' \
             AND r.id <> ALL($1) AND NOT EXISTS (SELECT 1 FROM chats c WHERE c.pending_run_id = r.id)",
        )
        .bind(active)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        let events = sqlx::query(
            "DELETE FROM trace_events e WHERE e.run_id <> ALL($1) \
             AND NOT EXISTS (SELECT 1 FROM runs r WHERE r.id = e.run_id)",
        )
        .bind(active)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        // Calls outside any run: provider connection tests.
        for sql in ["DELETE FROM tool_calls WHERE run_id IS NULL", "DELETE FROM llm_calls WHERE run_id IS NULL"] {
            sqlx::query(sql).execute(&mut *tx).await?;
        }
        let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM runs").fetch_one(&mut *tx).await?;
        tx.commit().await?;
        Ok((runs, events, kept))
    }
}
