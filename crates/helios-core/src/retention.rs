//! The retention janitor (docs/OBSERVABILITY.md §4): trace events, model and tool calls and quota
//! snapshots expire; runs, chats and messages stay for long-term statistics.

use crate::Helios;

impl Helios {
    /// Delete what is older than `HELIOS_TRACE_RETENTION_DAYS`.
    pub async fn apply_retention(&self) {
        match self.store.delete_expired(self.config.trace_retention_days as i32).await {
            Ok(0) => {}
            Ok(rows) => tracing::info!(rows, "retention: expired rows deleted"),
            Err(e) => tracing::warn!(error = %e, "retention failed"),
        }
    }
}
