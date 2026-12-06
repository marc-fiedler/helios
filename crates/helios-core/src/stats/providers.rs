//! Per-provider usage, quota snapshots and the quota poller.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;
use tokio_util::sync::CancellationToken;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::Helios;
use crate::error::Result;
use crate::providers::registry::{QuotaKind, descriptor};
use crate::providers::{ProviderKind, QuotaSnapshot};
use crate::store::calls::QuotaRow;
use crate::store::providers::ProviderRow;
use crate::store::stats::{NamedTokensRow, UsageRow};
use crate::traces::CallTrace;

#[derive(Debug, Clone, Default, Serialize, ToSchema)]
pub struct ProviderUsage {
    pub calls_24h: i64,
    pub errors_24h: i64,
    pub calls_7d: i64,
    pub errors_7d: i64,
    pub calls_total: i64,
    pub errors_total: i64,
    pub tokens_24h: i64,
    pub tokens_7d: i64,
    pub prompt_tokens_7d: i64,
    pub completion_tokens_7d: i64,
    /// Over the last 7 days.
    pub avg_tokens_per_sec: Option<f64>,
    pub p95_tokens_per_sec: Option<f64>,
    pub avg_ttft_ms: Option<f64>,
    pub last_used: Option<DateTime<Utc>>,
}

impl From<UsageRow> for ProviderUsage {
    fn from(r: UsageRow) -> Self {
        Self {
            calls_24h: r.calls_24h,
            errors_24h: r.errors_24h,
            calls_7d: r.calls_7d,
            errors_7d: r.errors_7d,
            calls_total: r.calls_total,
            errors_total: r.errors_total,
            tokens_24h: r.prompt_tokens_24h + r.completion_tokens_24h,
            tokens_7d: r.prompt_tokens_7d + r.completion_tokens_7d,
            prompt_tokens_7d: r.prompt_tokens_7d,
            completion_tokens_7d: r.completion_tokens_7d,
            avg_tokens_per_sec: r.avg_tokens_per_sec,
            p95_tokens_per_sec: r.p95_tokens_per_sec,
            avg_ttft_ms: r.avg_ttft_ms,
            last_used: r.last_used,
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct QuotaView {
    #[serde(flatten)]
    pub snapshot: QuotaSnapshot,
    pub taken_at: DateTime<Utc>,
    /// Older than two poll intervals: shown greyed, never as current.
    pub stale: bool,
}

pub fn quota_view(row: &QuotaRow, poll: Duration, now: DateTime<Utc>) -> QuotaView {
    let age = (now - row.taken_at).to_std().unwrap_or_default();
    QuotaView { snapshot: row.snapshot(), taken_at: row.taken_at, stale: age > poll * 2 }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct NamedTokens {
    pub name: String,
    pub calls: i64,
    pub tokens: i64,
}

impl From<NamedTokensRow> for NamedTokens {
    fn from(r: NamedTokensRow) -> Self {
        Self { name: r.name, calls: r.calls, tokens: r.tokens }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct DayTokens {
    pub day: NaiveDate,
    pub calls: i64,
    pub tokens: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct LastError {
    pub at: DateTime<Utc>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ProviderSummary {
    pub provider_id: Uuid,
    pub name: String,
    pub kind: ProviderKind,
    /// What kind of quota this provider kind reports.
    pub quota_kind: QuotaKind,
    pub usage: ProviderUsage,
    /// `null` until a snapshot exists ("unknown").
    pub quota: Option<QuotaView>,
    /// Why the last attempt to read the quota failed.
    pub quota_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ProviderStats {
    #[serde(flatten)]
    pub summary: ProviderSummary,
    pub top_models: Vec<NamedTokens>,
    pub top_agents: Vec<NamedTokens>,
    /// Last 14 days.
    pub tokens_per_day: Vec<DayTokens>,
    pub recent_calls: Vec<CallTrace>,
    pub last_error: Option<LastError>,
}

impl Helios {
    async fn summary_of(&self, id: Uuid, name: String, kind: &str, usage: &[UsageRow]) -> Result<ProviderSummary> {
        let kind = ProviderKind::parse(kind)?;
        let quota_kind = descriptor(kind).capabilities.quota;
        let quota = self.store.latest_quota(id).await?.map(|row| quota_view(&row, self.config.quota_poll, Utc::now()));
        let usage = usage.iter().find(|u| u.provider_id == id).cloned().unwrap_or_default().into();
        let quota_error = self.quota_errors.lock().unwrap_or_else(|e| e.into_inner()).get(&id).cloned();
        Ok(ProviderSummary { provider_id: id, name, kind, quota_kind, usage, quota, quota_error })
    }

    /// Usage and quota of every provider (the Providers page cards).
    pub async fn provider_summaries(&self) -> Result<Vec<ProviderSummary>> {
        let usage = self.store.provider_usage(None).await?;
        let mut out = Vec::new();
        for p in self.store.providers().await? {
            out.push(self.summary_of(p.id, p.name, &p.kind, &usage).await?);
        }
        Ok(out)
    }

    pub async fn provider_stats(&self, id: Uuid) -> Result<ProviderStats> {
        let row = self.provider_row(id).await?;
        let usage = self.store.provider_usage(Some(id)).await?;
        let summary = self.summary_of(row.id, row.name, &row.kind, &usage).await?;
        let recent = self.store.provider_recent_calls(id).await?;
        Ok(ProviderStats {
            summary,
            top_models: self.store.provider_top_models(id).await?.into_iter().map(Into::into).collect(),
            top_agents: self.store.provider_top_agents(id).await?.into_iter().map(Into::into).collect(),
            tokens_per_day: self
                .store
                .provider_days(id)
                .await?
                .into_iter()
                .map(|d| DayTokens { day: d.day, calls: d.calls, tokens: d.tokens })
                .collect(),
            recent_calls: recent.into_iter().map(Into::into).collect(),
            last_error: self.store.provider_last_error(id).await?.map(|(at, message)| LastError { at, message }),
        })
    }

    /// Ask every provider that can tell for its quota. A failure keeps the last good snapshot.
    pub async fn poll_quotas(&self) {
        let providers = match self.store.providers().await {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!(error = %e, "quota poll skipped");
                return;
            }
        };
        for row in providers.into_iter().filter(|p| p.enabled) {
            self.poll_quota(&row).await;
        }
    }

    pub(crate) async fn poll_quota(&self, row: &ProviderRow) {
        let Ok(instance) = self.provider_instance(row) else { return };
        if instance.descriptor().capabilities.quota == QuotaKind::None {
            return;
        }
        let error = match instance.quota().await {
            Ok(Some(snapshot)) => {
                if let Err(e) = self.store.insert_quota(row.id, &snapshot).await {
                    tracing::warn!(error = %e, "could not store the quota snapshot");
                }
                None
            }
            Ok(None) => None,
            Err(e) => {
                tracing::warn!(provider = %row.name, error = %e, "quota not available");
                Some(e.message)
            }
        };
        let mut errors = self.quota_errors.lock().unwrap_or_else(|e| e.into_inner());
        match error {
            Some(error) => errors.insert(row.id, error),
            None => errors.remove(&row.id),
        };
    }

    /// Background upkeep of a serving process, until `stop` fires.
    pub fn start_background(self: &Arc<Self>, stop: CancellationToken) {
        let app = self.clone();
        let stopped = stop.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(3600));
            loop {
                tokio::select! {
                    _ = stopped.cancelled() => break,
                    _ = tick.tick() => app.apply_retention().await,
                }
            }
        });
        let app = self.clone();
        let stopped = stop.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(60));
            loop {
                tokio::select! {
                    _ = stopped.cancelled() => break,
                    _ = tick.tick() => app.purge_collections().await,
                }
            }
        });
        let app = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(app.config.quota_poll);
            loop {
                tokio::select! {
                    _ = stop.cancelled() => break,
                    _ = tick.tick() => app.poll_quotas().await,
                }
            }
        });
    }
}
