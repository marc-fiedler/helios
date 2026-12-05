//! Executes agents as a dependency graph (docs/ORCHESTRATOR.md §6.2, §8): ready agents run in
//! parallel up to the limit, an agent whose dependency did not succeed is skipped, and the
//! scheduler returns only when every agent reached a final state.

use std::collections::BTreeMap;
use std::future::Future;
use std::time::Duration;

use futures::stream::{FuturesUnordered, StreamExt};
use serde::Serialize;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    Pending,
    Running,
    Succeeded,
    Failed,
    Skipped,
    Cancelled,
}

impl AgentStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub step: u32,
    pub waits_for: Vec<u32>,
}

/// How one agent ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ended {
    pub status: AgentStatus,
    pub output: Option<String>,
    /// `timeout`, `dependency_failed:2`, `run_timeout`, `cancelled` or an error message.
    pub cause: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub parallel: usize,
    pub agent_timeout: Duration,
    /// When the whole run must be over.
    pub deadline: Instant,
}

#[derive(Debug, Default)]
pub struct Schedule {
    pub results: BTreeMap<u32, Ended>,
    /// The run deadline cut agents off.
    pub timed_out: bool,
}

/// `execute(step, cancel)` runs one agent and returns its output or error. `changed` observes every
/// state change. Nothing new starts once `stop` fired or the deadline passed.
pub async fn schedule<E, Run, Changed, Observed>(
    nodes: &[Node],
    limits: Limits,
    stop: &CancellationToken,
    execute: E,
    mut changed: Changed,
) -> Schedule
where
    E: Fn(u32, CancellationToken) -> Run,
    Run: Future<Output = Result<String, String>>,
    Changed: FnMut(u32, AgentStatus, AgentStatus, Option<Ended>) -> Observed,
    Observed: Future<Output = ()>,
{
    let mut done = Schedule::default();
    let mut pending: BTreeMap<u32, &Node> = nodes.iter().map(|n| (n.step, n)).collect();
    let mut running = FuturesUnordered::new();
    let mut in_flight: Vec<u32> = Vec::new();
    let agents = stop.child_token();

    loop {
        // Skip agents whose input will never arrive (this may cascade).
        loop {
            let doomed = pending.values().find_map(|node| {
                node.waits_for.iter().find_map(|dependency| {
                    let ended = done.results.get(dependency)?;
                    (ended.status != AgentStatus::Succeeded).then_some((node.step, *dependency))
                })
            });
            let Some((step, dependency)) = doomed else { break };
            pending.remove(&step);
            let ended = Ended {
                status: AgentStatus::Skipped,
                output: None,
                cause: Some(format!("dependency_failed:{dependency}")),
            };
            changed(step, AgentStatus::Pending, AgentStatus::Skipped, Some(ended.clone())).await;
            done.results.insert(step, ended);
        }

        if !stop.is_cancelled() && !done.timed_out {
            let ready: Vec<u32> = pending
                .values()
                .filter(|n| {
                    n.waits_for.iter().all(|d| done.results.get(d).is_some_and(|r| r.status == AgentStatus::Succeeded))
                })
                .map(|n| n.step)
                .collect();
            for step in ready.into_iter().take(limits.parallel.saturating_sub(running.len())) {
                pending.remove(&step);
                in_flight.push(step);
                changed(step, AgentStatus::Pending, AgentStatus::Running, None).await;
                let cancel = agents.child_token();
                let work = execute(step, cancel.clone());
                running.push(async move {
                    let result = tokio::time::timeout(limits.agent_timeout, work).await;
                    if result.is_err() {
                        cancel.cancel();
                    }
                    (step, result)
                });
            }
        }

        if running.is_empty() {
            break;
        }

        let next = tokio::select! {
            biased;
            _ = stop.cancelled() => Err("cancelled"),
            _ = tokio::time::sleep_until(limits.deadline) => Err("run_timeout"),
            next = running.next() => Ok(next),
        };
        match next {
            Ok(Some((step, result))) => {
                in_flight.retain(|s| *s != step);
                let ended = match result {
                    Ok(Ok(output)) => Ended { status: AgentStatus::Succeeded, output: Some(output), cause: None },
                    Ok(Err(error)) => Ended { status: AgentStatus::Failed, output: None, cause: Some(error) },
                    Err(_) => Ended { status: AgentStatus::Failed, output: None, cause: Some("timeout".into()) },
                };
                changed(step, AgentStatus::Running, ended.status, Some(ended.clone())).await;
                done.results.insert(step, ended);
            }
            Ok(None) => break,
            Err(cause) => {
                // Abort what is running: dropping the futures closes provider calls and processes.
                agents.cancel();
                running.clear();
                done.timed_out = cause == "run_timeout";
                for step in std::mem::take(&mut in_flight) {
                    let ended = Ended { status: AgentStatus::Cancelled, output: None, cause: Some(cause.into()) };
                    changed(step, AgentStatus::Running, AgentStatus::Cancelled, Some(ended.clone())).await;
                    done.results.insert(step, ended);
                }
                break;
            }
        }
    }

    // Whatever never started.
    let cause = if stop.is_cancelled() {
        "cancelled"
    } else if done.timed_out {
        "run_timeout"
    } else {
        "unreachable"
    };
    for step in pending.into_keys() {
        let ended = Ended { status: AgentStatus::Cancelled, output: None, cause: Some(cause.into()) };
        changed(step, AgentStatus::Pending, AgentStatus::Cancelled, Some(ended.clone())).await;
        done.results.insert(step, ended);
    }
    done
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    fn node(step: u32, waits_for: &[u32]) -> Node {
        Node { step, waits_for: waits_for.to_vec() }
    }

    fn limits(parallel: usize) -> Limits {
        Limits { parallel, agent_timeout: Duration::from_secs(60), deadline: Instant::now() + Duration::from_secs(600) }
    }

    type Log = Arc<Mutex<Vec<String>>>;

    /// Agent `step` takes `seconds[step]`; negative seconds mean it fails after that long.
    async fn run(nodes: &[Node], limits: Limits, stop: &CancellationToken, seconds: &[i64]) -> (Schedule, Vec<String>) {
        let log: Log = Log::default();
        let seconds = seconds.to_vec();
        let execute = |step: u32, _cancel: CancellationToken| {
            let log = log.clone();
            let took = seconds[step as usize - 1];
            async move {
                log.lock().unwrap().push(format!("start {step}"));
                tokio::time::sleep(Duration::from_secs(took.unsigned_abs())).await;
                log.lock().unwrap().push(format!("end {step}"));
                if took < 0 { Err("boom".to_string()) } else { Ok(format!("out {step}")) }
            }
        };
        let result = schedule(nodes, limits, stop, execute, |_, _, _, _| async {}).await;
        let log = log.lock().unwrap().clone();
        (result, log)
    }

    fn statuses(s: &Schedule) -> Vec<AgentStatus> {
        s.results.values().map(|r| r.status).collect()
    }

    use AgentStatus::{Cancelled as C, Failed as F, Skipped as S, Succeeded as Ok_};

    #[tokio::test(start_paused = true)]
    async fn fan_out_and_fan_in_with_a_parallelism_bound() {
        let nodes = [node(1, &[]), node(2, &[]), node(3, &[]), node(4, &[1, 2, 3])];
        let (result, log) = run(&nodes, limits(2), &CancellationToken::new(), &[3, 5, 1, 1]).await;
        assert_eq!(statuses(&result), [Ok_, Ok_, Ok_, Ok_]);
        // 3 waits for a free slot; 4 waits for all three.
        assert_eq!(log, ["start 1", "start 2", "end 1", "start 3", "end 3", "end 2", "start 4", "end 4"]);
        assert_eq!(result.results[&4].output.as_deref(), Some("out 4"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_dependency_skips_its_dependants_transitively() {
        let nodes = [node(1, &[]), node(2, &[1]), node(3, &[2]), node(4, &[])];
        let (result, log) = run(&nodes, limits(4), &CancellationToken::new(), &[-1, 1, 1, 2]).await;
        assert_eq!(statuses(&result), [F, S, S, Ok_]);
        assert_eq!(result.results[&2].cause.as_deref(), Some("dependency_failed:1"));
        assert_eq!(result.results[&3].cause.as_deref(), Some("dependency_failed:2"));
        assert!(!log.contains(&"start 2".to_string()));
    }

    #[tokio::test(start_paused = true)]
    async fn agent_and_run_timeouts() {
        let nodes = [node(1, &[]), node(2, &[]), node(3, &[2])];
        let mut l = limits(4);
        l.agent_timeout = Duration::from_secs(10);
        let (result, _) = run(&nodes, l, &CancellationToken::new(), &[100, 2, 1]).await;
        assert_eq!(statuses(&result), [F, Ok_, Ok_]);
        assert_eq!(result.results[&1].cause.as_deref(), Some("timeout"));
        assert!(!result.timed_out);

        l.deadline = Instant::now() + Duration::from_secs(5);
        let (result, _) = run(&nodes, l, &CancellationToken::new(), &[100, 2, 100]).await;
        assert!(result.timed_out);
        assert_eq!(statuses(&result), [C, Ok_, C]);
    }

    #[tokio::test(start_paused = true)]
    async fn cancel_stops_running_and_pending_agents() {
        let nodes = [node(1, &[]), node(2, &[]), node(3, &[1])];
        let stop = CancellationToken::new();
        let trigger = stop.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            trigger.cancel();
        });
        let (result, log) = run(&nodes, limits(4), &stop, &[100, 1, 1]).await;
        assert_eq!(statuses(&result), [C, Ok_, C]);
        assert!(!log.contains(&"end 1".to_string()) && !log.contains(&"start 3".to_string()));
    }
}
