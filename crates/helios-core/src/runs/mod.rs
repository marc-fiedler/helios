//! Runs: one user turn each, executed in the background and observed through an event stream
//! (docs/ORCHESTRATOR.md §2, §8). A run never depends on the HTTP request that started it.

pub mod agent_loop;
pub mod aggregate;
mod complex;
pub mod context;
pub mod control;
mod control_turn;
pub mod events;
pub mod execute;
pub mod manager;
pub mod scheduler;
mod simple;
pub mod suspend;
mod worker;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

pub use events::{RunEvent, RunStream};
pub use manager::{RunHandle, RunManager};

use crate::providers::{Purpose, TokenUsage};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    /// Only reported to a client that did not wait for the end.
    Running,
    Preparing,
    Planning,
    Acknowledging,
    Executing,
    ExecutingSimple,
    Synthesizing,
    AwaitingClientTool,
    Completed,
    CompletedWithErrors,
    Failed,
    Cancelled,
    Interrupted,
}

impl RunStatus {
    /// Nothing will happen to the run any more.
    pub fn is_final(self) -> bool {
        matches!(self, Self::Completed | Self::CompletedWithErrors | Self::Failed | Self::Cancelled | Self::Interrupted)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Preparing => "preparing",
            Self::Planning => "planning",
            Self::Acknowledging => "acknowledging",
            Self::Executing => "executing",
            Self::ExecutingSimple => "executing_simple",
            Self::Synthesizing => "synthesizing",
            Self::AwaitingClientTool => "awaiting_client_tool",
            Self::Completed => "completed",
            Self::CompletedWithErrors => "completed_with_errors",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
        }
    }
}

/// Tokens of a run by purpose (`plan`, `ack`, `workers`, `synthesis`, `control`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
#[serde(transparent)]
pub struct UsageBreakdown(pub BTreeMap<String, TokenUsage>);

impl UsageBreakdown {
    pub fn add(&mut self, purpose: Purpose, usage: TokenUsage) {
        // Workers are reported under the plural the API documents.
        let key = match purpose {
            Purpose::Worker => "workers",
            other => other.as_str(),
        };
        self.0.entry(key.to_string()).or_default().add(usage);
    }

    pub fn total(&self) -> TokenUsage {
        self.0.values().fold(TokenUsage::default(), |mut sum, u| {
            sum.add(*u);
            sum
        })
    }
}
