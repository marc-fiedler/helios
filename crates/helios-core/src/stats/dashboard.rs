//! The Dashboard's numbers. An empty database yields zeros, never errors.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::Helios;
use crate::error::Result;
use crate::store::dashboard::GroupRow;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub enum Window {
    #[serde(rename = "24h")]
    Day,
    #[default]
    #[serde(rename = "7d")]
    Week,
    #[serde(rename = "30d")]
    Month,
}

impl Window {
    fn hours(self) -> i32 {
        match self {
            Self::Day => 24,
            Self::Week => 7 * 24,
            Self::Month => 30 * 24,
        }
    }

    fn bucket(self) -> &'static str {
        match self {
            Self::Day => "hour",
            _ => "day",
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct Bucket {
    pub start: DateTime<Utc>,
    pub requests: i64,
    pub tokens: i64,
    pub tokens_per_sec: Option<f64>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct Count {
    pub name: String,
    pub count: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct Ranked {
    pub name: String,
    /// Runs (agents) or calls (models, tools).
    pub calls: i64,
    pub tokens: i64,
    pub errors: i64,
    pub avg_tokens_per_sec: Option<f64>,
    pub p95_tokens_per_sec: Option<f64>,
}

impl From<GroupRow> for Ranked {
    fn from(r: GroupRow) -> Self {
        Self {
            name: r.name,
            calls: r.calls,
            tokens: r.tokens,
            errors: r.errors,
            avg_tokens_per_sec: r.avg_tokens_per_sec,
            p95_tokens_per_sec: r.p95_tokens_per_sec,
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct PlanQuality {
    /// Runs that reached planning.
    pub planned: i64,
    /// Share of plans that needed a repair round.
    pub repair_rate: f64,
    /// Share of runs that failed with `invalid_plan`.
    pub invalid_rate: f64,
    /// Share of accepted plans with `low` confidence.
    pub low_confidence_share: f64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct Dashboard {
    pub window: Window,
    pub active_runs: usize,
    pub requests: i64,
    pub runs: i64,
    pub tokens: i64,
    pub avg_tokens_per_sec: Option<f64>,
    pub p95_tokens_per_sec: Option<f64>,
    pub run_duration_p50_ms: Option<f64>,
    pub run_duration_p95_ms: Option<f64>,
    pub first_token_p50_ms: Option<f64>,
    pub first_token_p95_ms: Option<f64>,
    /// Hourly for 24 h, daily otherwise.
    pub series: Vec<Bucket>,
    pub runs_by_status: Vec<Count>,
    pub runs_by_complexity: Vec<Count>,
    pub tokens_by_purpose: Vec<Count>,
    pub top_agents: Vec<Ranked>,
    pub top_models: Vec<Ranked>,
    pub top_tools: Vec<Ranked>,
    pub plan_quality: PlanQuality,
}

fn counts(rows: Vec<(String, i64)>) -> Vec<Count> {
    rows.into_iter().map(|(name, count)| Count { name, count }).collect()
}

fn share(part: i64, whole: i64) -> f64 {
    if whole == 0 { 0.0 } else { part as f64 / whole as f64 }
}

impl Helios {
    pub async fn dashboard(&self, window: Window) -> Result<Dashboard> {
        let hours = window.hours();
        let store = &self.store;
        let totals = store.dashboard_totals(hours).await?;
        let first_token = store.dashboard_first_token(hours).await?;
        Ok(Dashboard {
            window,
            active_runs: self.runs.active_count(),
            requests: totals.requests,
            runs: totals.runs,
            tokens: totals.tokens,
            avg_tokens_per_sec: totals.avg_tokens_per_sec,
            p95_tokens_per_sec: totals.p95_tokens_per_sec,
            run_duration_p50_ms: totals.duration_p50_ms,
            run_duration_p95_ms: totals.duration_p95_ms,
            first_token_p50_ms: first_token.p50,
            first_token_p95_ms: first_token.p95,
            series: store
                .dashboard_series(hours, window.bucket())
                .await?
                .into_iter()
                .map(|b| Bucket {
                    start: b.bucket,
                    requests: b.requests,
                    tokens: b.tokens,
                    tokens_per_sec: b.tokens_per_sec,
                })
                .collect(),
            runs_by_status: counts(store.dashboard_statuses(hours).await?),
            runs_by_complexity: counts(store.dashboard_complexities(hours).await?),
            tokens_by_purpose: counts(store.dashboard_purposes(hours).await?),
            top_agents: store.dashboard_agents(hours).await?.into_iter().map(Into::into).collect(),
            top_models: store.dashboard_models(hours).await?.into_iter().map(Into::into).collect(),
            top_tools: store.dashboard_tools(hours).await?.into_iter().map(Into::into).collect(),
            plan_quality: PlanQuality {
                planned: totals.planned,
                repair_rate: share(totals.repaired, totals.planned),
                invalid_rate: share(totals.invalid, totals.planned),
                low_confidence_share: share(totals.low_confidence, totals.accepted),
            },
        })
    }
}
