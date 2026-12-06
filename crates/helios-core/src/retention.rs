//! The retention janitor (docs/OBSERVABILITY.md §4): trace events, model and tool calls and quota
//! snapshots expire; runs, chats and messages stay for long-term statistics.
//!
//! The manual purge is the reset the janitor never does: it also removes finished runs.

use serde::Serialize;
use utoipa::ToSchema;

use crate::Helios;
use crate::error::Result;

/// What a purge of the traces removed.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct PurgeReport {
    pub runs_deleted: u64,
    pub events_deleted: u64,
    /// Runs left alone: still working, waiting for client tool results, or with an undelivered answer.
    pub runs_kept: i64,
}

impl Helios {
    /// Delete all traces and call logs. Chats, messages and memory are not touched.
    pub async fn purge_traces(&self) -> Result<PurgeReport> {
        // Queued events must not reappear after the delete.
        self.tracer.flush().await;
        let active: Vec<_> = self.runs.all().iter().map(|r| r.run_id).collect();
        let (runs_deleted, events_deleted, runs_kept) = self.store.purge_traces(&active).await?;
        tracing::info!(runs_deleted, events_deleted, runs_kept, "traces purged");
        Ok(PurgeReport { runs_deleted, events_deleted, runs_kept })
    }

    /// Delete what is older than `HELIOS_TRACE_RETENTION_DAYS`.
    pub async fn apply_retention(&self) {
        match self.store.delete_expired(self.config.trace_retention_days as i32).await {
            Ok(0) => {}
            Ok(rows) => tracing::info!(rows, "retention: expired rows deleted"),
            Err(e) => tracing::warn!(error = %e, "retention failed"),
        }
    }
}
