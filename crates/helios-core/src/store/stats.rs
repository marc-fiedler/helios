//! Aggregates over `llm_calls` for provider cards and the dashboard.

use chrono::{DateTime, NaiveDate, Utc};
use sqlx::FromRow;
use uuid::Uuid;

use super::Store;
use crate::error::Result;

#[derive(Debug, Clone, Default, FromRow)]
pub struct UsageRow {
    pub provider_id: Uuid,
    pub calls_24h: i64,
    pub errors_24h: i64,
    pub calls_7d: i64,
    pub errors_7d: i64,
    pub calls_total: i64,
    pub errors_total: i64,
    pub prompt_tokens_24h: i64,
    pub completion_tokens_24h: i64,
    pub prompt_tokens_7d: i64,
    pub completion_tokens_7d: i64,
    pub avg_tokens_per_sec: Option<f64>,
    pub p95_tokens_per_sec: Option<f64>,
    pub avg_ttft_ms: Option<f64>,
    pub last_used: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, FromRow)]
pub struct NamedTokensRow {
    pub name: String,
    pub calls: i64,
    pub tokens: i64,
}

#[derive(Debug, Clone, FromRow)]
pub struct DayRow {
    pub day: NaiveDate,
    pub calls: i64,
    pub tokens: i64,
}

impl Store {
    /// One row per provider that ever made a call; `only` restricts it to one. Rates cover 7 days.
    pub async fn provider_usage(&self, only: Option<Uuid>) -> Result<Vec<UsageRow>> {
        Ok(sqlx::query_as(
            "SELECT provider_id, \
             count(*) FILTER (WHERE started_at > now() - interval '24 hours') AS calls_24h, \
             count(*) FILTER (WHERE started_at > now() - interval '24 hours' AND status NOT IN ('ok', 'cancelled')) AS errors_24h, \
             count(*) FILTER (WHERE started_at > now() - interval '7 days') AS calls_7d, \
             count(*) FILTER (WHERE started_at > now() - interval '7 days' AND status NOT IN ('ok', 'cancelled')) AS errors_7d, \
             count(*) AS calls_total, \
             count(*) FILTER (WHERE status NOT IN ('ok', 'cancelled')) AS errors_total, \
             coalesce(sum(prompt_tokens) FILTER (WHERE started_at > now() - interval '24 hours'), 0)::bigint AS prompt_tokens_24h, \
             coalesce(sum(completion_tokens) FILTER (WHERE started_at > now() - interval '24 hours'), 0)::bigint AS completion_tokens_24h, \
             coalesce(sum(prompt_tokens) FILTER (WHERE started_at > now() - interval '7 days'), 0)::bigint AS prompt_tokens_7d, \
             coalesce(sum(completion_tokens) FILTER (WHERE started_at > now() - interval '7 days'), 0)::bigint AS completion_tokens_7d, \
             (avg(tokens_per_sec) FILTER (WHERE started_at > now() - interval '7 days'))::float8 AS avg_tokens_per_sec, \
             (percentile_cont(0.95) WITHIN GROUP (ORDER BY tokens_per_sec) \
                 FILTER (WHERE started_at > now() - interval '7 days'))::float8 AS p95_tokens_per_sec, \
             (avg(ttft_ms) FILTER (WHERE started_at > now() - interval '7 days'))::float8 AS avg_ttft_ms, \
             max(started_at) AS last_used \
             FROM llm_calls WHERE provider_id IS NOT NULL AND ($1::uuid IS NULL OR provider_id = $1) \
             GROUP BY provider_id",
        )
        .bind(only)
        .fetch_all(self.pool())
        .await?)
    }

    pub async fn provider_top_models(&self, provider_id: Uuid) -> Result<Vec<NamedTokensRow>> {
        Ok(sqlx::query_as(
            "SELECT model_name AS name, count(*) AS calls, \
             coalesce(sum(prompt_tokens + completion_tokens), 0)::bigint AS tokens \
             FROM llm_calls WHERE provider_id = $1 AND started_at > now() - interval '7 days' \
             GROUP BY model_name ORDER BY tokens DESC, name LIMIT 5",
        )
        .bind(provider_id)
        .fetch_all(self.pool())
        .await?)
    }

    pub async fn provider_top_agents(&self, provider_id: Uuid) -> Result<Vec<NamedTokensRow>> {
        Ok(sqlx::query_as(
            "SELECT r.agent_name AS name, count(*) AS calls, \
             coalesce(sum(l.prompt_tokens + l.completion_tokens), 0)::bigint AS tokens \
             FROM llm_calls l JOIN runs r ON r.id = l.run_id \
             WHERE l.provider_id = $1 AND l.started_at > now() - interval '7 days' \
             GROUP BY r.agent_name ORDER BY tokens DESC, name LIMIT 5",
        )
        .bind(provider_id)
        .fetch_all(self.pool())
        .await?)
    }

    /// 14 days including today, days without calls as zero.
    pub async fn provider_days(&self, provider_id: Uuid) -> Result<Vec<DayRow>> {
        Ok(sqlx::query_as(
            "SELECT d::date AS day, count(l.id) AS calls, \
             coalesce(sum(l.prompt_tokens + l.completion_tokens), 0)::bigint AS tokens \
             FROM generate_series(current_date - 13, current_date, interval '1 day') AS d \
             LEFT JOIN llm_calls l ON l.provider_id = $1 AND l.started_at >= d AND l.started_at < d + interval '1 day' \
             GROUP BY d ORDER BY d",
        )
        .bind(provider_id)
        .fetch_all(self.pool())
        .await?)
    }

    pub async fn provider_recent_calls(&self, provider_id: Uuid) -> Result<Vec<super::traces::CallListRow>> {
        Ok(sqlx::query_as(
            "SELECT id, run_agent_id, provider_name, model_name, purpose, prompt_tokens, completion_tokens, ttft_ms, \
             latency_ms, tokens_per_sec, status, error, started_at FROM llm_calls WHERE provider_id = $1 \
             ORDER BY started_at DESC LIMIT 20",
        )
        .bind(provider_id)
        .fetch_all(self.pool())
        .await?)
    }

    pub async fn provider_last_error(&self, provider_id: Uuid) -> Result<Option<(DateTime<Utc>, String)>> {
        Ok(sqlx::query_as(
            "SELECT started_at, error FROM llm_calls \
             WHERE provider_id = $1 AND error IS NOT NULL AND status <> 'cancelled' ORDER BY started_at DESC LIMIT 1",
        )
        .bind(provider_id)
        .fetch_optional(self.pool())
        .await?)
    }
}
