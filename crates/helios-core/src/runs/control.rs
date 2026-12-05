//! Looking at and stopping runs.

use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::json;
use uuid::Uuid;

use super::manager::RunSnapshot;
use crate::Helios;
use crate::error::{Error, Result};

/// Who asks: the operator, or a caller identified by their access key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunAccess {
    Admin,
    /// Only runs of this `user_fp`.
    Caller(String),
}

impl RunAccess {
    fn user_fp(&self) -> Option<&str> {
        match self {
            Self::Admin => None,
            Self::Caller(fp) => Some(fp),
        }
    }
}

impl Helios {
    /// A run the caller may see. Others' runs are reported as unknown, not as forbidden.
    async fn visible_run(&self, run_id: Uuid, access: &RunAccess) -> Result<crate::store::runs::RunRow> {
        let run = self.run_row(run_id).await?;
        if access.user_fp().is_some_and(|fp| fp != run.user_fp) {
            return Err(Error::NotFound(format!("run {run_id} not found")));
        }
        Ok(run)
    }

    /// The live state of a run; finished runs are read from the database.
    pub async fn run_snapshot(&self, run_id: Uuid, access: &RunAccess) -> Result<RunSnapshot> {
        let run = self.visible_run(run_id, access).await?;
        if let Some(handle) = self.runs.get(run_id) {
            return Ok(handle.snapshot());
        }
        let status = serde_json::from_value(json!(run.status)).map_err(|e| Error::Internal(e.to_string()))?;
        let agents = self
            .store
            .run_agents(run_id)
            .await?
            .into_iter()
            .map(|a| super::manager::AgentSnapshot {
                step: a.step as u32,
                role: a.role,
                status: a.status,
                elapsed_ms: a.started_at.zip(a.finished_at).map(|(s, f)| (f - s).num_milliseconds().max(0) as u64),
            })
            .collect();
        let elapsed = run.finished_at.unwrap_or_else(chrono::Utc::now) - run.started_at;
        Ok(RunSnapshot {
            run_id,
            chat_id: run.chat_id,
            status,
            elapsed_ms: elapsed.num_milliseconds().max(0) as u64,
            agents,
        })
    }

    /// Graceful shutdown: refuse new runs, let working ones finish for `grace`, then interrupt
    /// the rest and give them a moment to record it.
    pub async fn shutdown(&self, grace: Duration) {
        self.runs.drain();
        if !self.wait_for_runs(grace).await {
            let remaining = self.runs.all();
            tracing::warn!(runs = remaining.len(), "interrupting runs that did not finish in time");
            for run in remaining {
                run.interrupted.store(true, Ordering::SeqCst);
                run.cancel.cancel();
            }
            self.wait_for_runs(Duration::from_secs(10)).await;
        }
        self.flush().await;
    }

    async fn wait_for_runs(&self, limit: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + limit;
        while self.runs.active_count() > 0 {
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        true
    }

    /// Stop an active run. Stopping a finished run is a conflict.
    pub async fn cancel_run(&self, run_id: Uuid, access: &RunAccess) -> Result<()> {
        let run = self.visible_run(run_id, access).await?;
        // A run that is already ending (or was just told to) cannot be stopped again.
        let running = self.runs.get(run_id).filter(|h| !h.status().is_final() && !h.cancel.is_cancelled());
        let Some(handle) = running else {
            return Err(Error::Conflict(format!("the run is not active (status {})", run.status)));
        };
        let user_fp = access.user_fp().unwrap_or(&run.user_fp);
        self.tracer
            .run(run_id, run.chat_id, run.project_id, &run.user_fp)
            .event("run.cancelled", json!({ "by": "api", "user_fp": user_fp }));
        handle.cancel.cancel();
        Ok(())
    }
}
