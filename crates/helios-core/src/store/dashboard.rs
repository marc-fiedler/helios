//! Aggregates of the Dashboard. `$1` is the window in hours.

use chrono::{DateTime, Utc};
use sqlx::FromRow;

use super::Store;
use crate::error::Result;

#[derive(Debug, Clone, FromRow)]
pub struct TotalsRow {
    pub requests: i64,
    pub runs: i64,
    pub tokens: i64,
    pub avg_tokens_per_sec: Option<f64>,
    pub p95_tokens_per_sec: Option<f64>,
    pub duration_p50_ms: Option<f64>,
    pub duration_p95_ms: Option<f64>,
    pub planned: i64,
    pub repaired: i64,
    pub invalid: i64,
    pub low_confidence: i64,
    pub accepted: i64,
}

#[derive(Debug, Clone, FromRow)]
pub struct BucketRow {
    pub bucket: DateTime<Utc>,
    pub requests: i64,
    pub tokens: i64,
    pub tokens_per_sec: Option<f64>,
}

#[derive(Debug, Clone, FromRow)]
pub struct GroupRow {
    pub name: String,
    pub calls: i64,
    pub tokens: i64,
    pub errors: i64,
    pub avg_tokens_per_sec: Option<f64>,
    pub p95_tokens_per_sec: Option<f64>,
}

#[derive(Debug, Clone, FromRow)]
pub struct PercentilesRow {
    pub p50: Option<f64>,
    pub p95: Option<f64>,
}

macro_rules! since {
    () => {
        "now() - make_interval(hours => $1)"
    };
}

impl Store {
    pub async fn dashboard_totals(&self, hours: i32) -> Result<TotalsRow> {
        Ok(sqlx::query_as(concat!(
            "WITH r AS (SELECT * FROM runs WHERE started_at > ",
            since!(),
            "), l AS (SELECT * FROM llm_calls WHERE started_at > ",
            since!(),
            "), repaired AS (SELECT DISTINCT run_id FROM trace_events WHERE kind = 'decision.plan_invalid' AND ts > ",
            since!(),
            ") SELECT \
             (SELECT count(*) FROM trace_events WHERE kind = 'request.received' AND ts > ",
            since!(),
            ") AS requests, \
             (SELECT count(*) FROM r) AS runs, \
             (SELECT coalesce(sum(prompt_tokens + completion_tokens), 0)::bigint FROM l) AS tokens, \
             (SELECT avg(tokens_per_sec)::float8 FROM l) AS avg_tokens_per_sec, \
             (SELECT (percentile_cont(0.95) WITHIN GROUP (ORDER BY tokens_per_sec))::float8 FROM l) AS p95_tokens_per_sec, \
             (SELECT (percentile_cont(0.5) WITHIN GROUP (ORDER BY extract(epoch FROM finished_at - started_at) * 1000))::float8 \
                 FROM r WHERE finished_at IS NOT NULL) AS duration_p50_ms, \
             (SELECT (percentile_cont(0.95) WITHIN GROUP (ORDER BY extract(epoch FROM finished_at - started_at) * 1000))::float8 \
                 FROM r WHERE finished_at IS NOT NULL) AS duration_p95_ms, \
             (SELECT count(*) FROM r WHERE complexity IS NOT NULL OR error_code = 'invalid_plan') AS planned, \
             (SELECT count(*) FROM r WHERE complexity IS NOT NULL AND id IN (SELECT run_id FROM repaired)) AS repaired, \
             (SELECT count(*) FROM r WHERE error_code = 'invalid_plan') AS invalid, \
             (SELECT count(*) FROM r WHERE plan->>'confidence' = 'low') AS low_confidence, \
             (SELECT count(*) FROM r WHERE plan IS NOT NULL) AS accepted",
        ))
        .bind(hours)
        .fetch_one(self.pool())
        .await?)
    }

    /// Time series in buckets of `unit` (`hour` or `day`), empty buckets included.
    pub async fn dashboard_series(&self, hours: i32, unit: &str) -> Result<Vec<BucketRow>> {
        Ok(sqlx::query_as(
            "WITH b AS (SELECT generate_series( \
                 date_trunc($2, now() - make_interval(hours => $1)) + ('1 ' || $2)::interval, \
                 date_trunc($2, now()), ('1 ' || $2)::interval) AS bucket), \
             q AS (SELECT date_trunc($2, ts) AS bucket, count(*) AS n FROM trace_events \
                 WHERE kind = 'request.received' AND ts > now() - make_interval(hours => $1) GROUP BY 1), \
             l AS (SELECT date_trunc($2, started_at) AS bucket, \
                 coalesce(sum(prompt_tokens + completion_tokens), 0)::bigint AS tokens, \
                 avg(tokens_per_sec)::float8 AS tps FROM llm_calls \
                 WHERE started_at > now() - make_interval(hours => $1) GROUP BY 1) \
             SELECT b.bucket, coalesce(q.n, 0) AS requests, coalesce(l.tokens, 0) AS tokens, l.tps AS tokens_per_sec \
             FROM b LEFT JOIN q USING (bucket) LEFT JOIN l USING (bucket) ORDER BY b.bucket",
        )
        .bind(hours)
        .bind(unit)
        .fetch_all(self.pool())
        .await?)
    }

    pub async fn dashboard_statuses(&self, hours: i32) -> Result<Vec<(String, i64)>> {
        Ok(sqlx::query_as(concat!(
            "SELECT status, count(*) FROM runs WHERE started_at > ",
            since!(),
            " GROUP BY status ORDER BY 2 DESC, 1"
        ))
        .bind(hours)
        .fetch_all(self.pool())
        .await?)
    }

    pub async fn dashboard_complexities(&self, hours: i32) -> Result<Vec<(String, i64)>> {
        Ok(sqlx::query_as(concat!(
            "SELECT complexity, count(*) FROM runs WHERE complexity IS NOT NULL AND started_at > ",
            since!(),
            " GROUP BY complexity ORDER BY 2 DESC, 1"
        ))
        .bind(hours)
        .fetch_all(self.pool())
        .await?)
    }

    pub async fn dashboard_purposes(&self, hours: i32) -> Result<Vec<(String, i64)>> {
        Ok(sqlx::query_as(concat!(
            "SELECT purpose, coalesce(sum(prompt_tokens + completion_tokens), 0)::bigint FROM llm_calls \
             WHERE started_at > ",
            since!(),
            " GROUP BY purpose ORDER BY 2 DESC, 1"
        ))
        .bind(hours)
        .fetch_all(self.pool())
        .await?)
    }

    pub async fn dashboard_agents(&self, hours: i32) -> Result<Vec<GroupRow>> {
        Ok(sqlx::query_as(concat!(
            "SELECT agent_name AS name, count(*) AS calls, \
             coalesce(sum(prompt_tokens + completion_tokens), 0)::bigint AS tokens, \
             count(*) FILTER (WHERE status = 'failed') AS errors, \
             NULL::float8 AS avg_tokens_per_sec, NULL::float8 AS p95_tokens_per_sec \
             FROM runs WHERE started_at > ",
            since!(),
            " GROUP BY agent_name ORDER BY calls DESC, tokens DESC, name LIMIT 10"
        ))
        .bind(hours)
        .fetch_all(self.pool())
        .await?)
    }

    pub async fn dashboard_models(&self, hours: i32) -> Result<Vec<GroupRow>> {
        Ok(sqlx::query_as(concat!(
            "SELECT provider_name || ' · ' || model_name AS name, count(*) AS calls, \
             coalesce(sum(prompt_tokens + completion_tokens), 0)::bigint AS tokens, \
             count(*) FILTER (WHERE status NOT IN ('ok', 'cancelled')) AS errors, \
             avg(tokens_per_sec)::float8 AS avg_tokens_per_sec, \
             (percentile_cont(0.95) WITHIN GROUP (ORDER BY tokens_per_sec))::float8 AS p95_tokens_per_sec \
             FROM llm_calls WHERE started_at > ",
            since!(),
            " GROUP BY 1 ORDER BY tokens DESC, name LIMIT 10"
        ))
        .bind(hours)
        .fetch_all(self.pool())
        .await?)
    }

    pub async fn dashboard_tools(&self, hours: i32) -> Result<Vec<GroupRow>> {
        Ok(sqlx::query_as(concat!(
            "SELECT name, count(*) AS calls, 0::bigint AS tokens, count(*) FILTER (WHERE status <> 'ok') AS errors, \
             NULL::float8 AS avg_tokens_per_sec, NULL::float8 AS p95_tokens_per_sec \
             FROM tool_calls WHERE source = 'mcp' AND created_at > ",
            since!(),
            " GROUP BY name ORDER BY calls DESC, name LIMIT 10"
        ))
        .bind(hours)
        .fetch_all(self.pool())
        .await?)
    }

    /// Time until the user saw the first token: the earliest user-facing call of each run.
    pub async fn dashboard_first_token(&self, hours: i32) -> Result<PercentilesRow> {
        Ok(sqlx::query_as(concat!(
            "WITH f AS (SELECT r.id, min(extract(epoch FROM l.started_at - r.started_at) * 1000 + l.ttft_ms) AS ms \
             FROM runs r JOIN llm_calls l ON l.run_id = r.id \
             WHERE l.ttft_ms IS NOT NULL AND r.started_at > ",
            since!(),
            " AND (l.purpose IN ('ack', 'synthesis', 'control') OR (l.purpose = 'worker' AND r.complexity = 'SIMPLE')) \
             GROUP BY r.id) \
             SELECT (percentile_cont(0.5) WITHIN GROUP (ORDER BY ms))::float8 AS p50, \
             (percentile_cont(0.95) WITHIN GROUP (ORDER BY ms))::float8 AS p95 FROM f"
        ))
        .bind(hours)
        .fetch_one(self.pool())
        .await?)
    }
}
