//! Owns every active run. HTTP handlers subscribe to runs; they never own them.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde::Serialize;
use tokio_util::sync::CancellationToken;
use utoipa::ToSchema;
use uuid::Uuid;

use super::RunStatus;
use super::events::EventLog;
use super::scheduler::AgentStatus;
use crate::error::{Error, Result};

struct AgentProgress {
    step: u32,
    role: String,
    status: AgentStatus,
    started: Option<Instant>,
    ended: Option<Instant>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AgentSnapshot {
    pub step: u32,
    pub role: String,
    /// `pending`, `running`, `succeeded`, `failed`, `skipped` or `cancelled`.
    pub status: String,
    pub elapsed_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct RunSnapshot {
    pub run_id: Uuid,
    pub chat_id: Uuid,
    pub status: RunStatus,
    pub elapsed_ms: u64,
    pub agents: Vec<AgentSnapshot>,
}

pub struct RunHandle {
    pub run_id: Uuid,
    pub chat_id: Uuid,
    pub user_fp: String,
    /// A status / stop turn about another run; it is not itself "the active run" of the chat.
    pub control: bool,
    pub events: Arc<EventLog>,
    pub cancel: CancellationToken,
    /// Cancelled because the process is shutting down, not on request.
    pub interrupted: AtomicBool,
    pub started: Instant,
    status: Mutex<RunStatus>,
    agents: Mutex<Vec<AgentProgress>>,
}

impl RunHandle {
    pub fn status(&self) -> RunStatus {
        *self.status.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn set_status(&self, status: RunStatus) {
        *self.status.lock().unwrap_or_else(|e| e.into_inner()) = status;
    }

    fn agents_lock(&self) -> std::sync::MutexGuard<'_, Vec<AgentProgress>> {
        self.agents.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn plan_agents(&self, agents: impl IntoIterator<Item = (u32, String)>) {
        *self.agents_lock() = agents
            .into_iter()
            .map(|(step, role)| AgentProgress { step, role, status: AgentStatus::Pending, started: None, ended: None })
            .collect();
    }

    pub(crate) fn agent_changed(&self, step: u32, status: AgentStatus) {
        if let Some(agent) = self.agents_lock().iter_mut().find(|a| a.step == step) {
            agent.status = status;
            match status {
                AgentStatus::Running => agent.started = Some(Instant::now()),
                AgentStatus::Pending => {}
                _ => agent.ended = Some(Instant::now()),
            }
        }
    }

    /// The live state of the run.
    pub fn snapshot(&self) -> RunSnapshot {
        RunSnapshot {
            run_id: self.run_id,
            chat_id: self.chat_id,
            status: self.status(),
            elapsed_ms: self.started.elapsed().as_millis() as u64,
            agents: self
                .agents_lock()
                .iter()
                .map(|a| AgentSnapshot {
                    step: a.step,
                    role: a.role.clone(),
                    status: a.status.as_str().to_string(),
                    elapsed_ms: a.started.map(|s| (a.ended.unwrap_or_else(Instant::now) - s).as_millis() as u64),
                })
                .collect(),
        }
    }
}

#[derive(Default)]
pub struct RunManager {
    runs: Mutex<HashMap<Uuid, Arc<RunHandle>>>,
    draining: AtomicBool,
}

impl RunManager {
    fn runs(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, Arc<RunHandle>>> {
        self.runs.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Add a run. A task (not a control turn) is refused when the caller already has `limit`
    /// working; nothing is accepted during shutdown.
    pub fn register(
        &self,
        run_id: Uuid,
        chat_id: Uuid,
        user_fp: &str,
        control: bool,
        limit: usize,
    ) -> Result<Arc<RunHandle>> {
        if self.draining.load(Ordering::SeqCst) {
            return Err(Error::NotConfigured("Helios is shutting down".into()));
        }
        let mut runs = self.runs();
        if !control && runs.values().filter(|r| !r.control && r.user_fp == user_fp).count() >= limit {
            return Err(Error::RateLimited(format!(
                "you already have {limit} tasks running; wait for one to finish or stop it"
            )));
        }
        let handle = Arc::new(RunHandle {
            run_id,
            chat_id,
            user_fp: user_fp.to_string(),
            control,
            events: Arc::default(),
            cancel: CancellationToken::new(),
            interrupted: AtomicBool::new(false),
            started: Instant::now(),
            status: Mutex::new(RunStatus::Preparing),
            agents: Mutex::default(),
        });
        runs.insert(run_id, handle.clone());
        Ok(handle)
    }

    /// Stop accepting runs.
    pub fn drain(&self) {
        self.draining.store(true, Ordering::SeqCst);
    }

    pub fn remove(&self, run_id: Uuid) {
        self.runs().remove(&run_id);
    }

    pub fn get(&self, run_id: Uuid) -> Option<Arc<RunHandle>> {
        self.runs().get(&run_id).cloned()
    }

    /// The oldest run still working on a chat.
    pub fn active_on_chat(&self, chat_id: Uuid) -> Option<Arc<RunHandle>> {
        self.runs().values().filter(|r| r.chat_id == chat_id && !r.control).min_by_key(|r| r.started).cloned()
    }

    pub fn active_count(&self) -> usize {
        self.runs().len()
    }

    pub fn all(&self) -> Vec<Arc<RunHandle>> {
        self.runs().values().cloned().collect()
    }
}
