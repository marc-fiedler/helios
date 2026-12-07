//! Runs and their worker agents.

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::FromRow;
use sqlx::types::Json;
use uuid::Uuid;

use super::Store;
use crate::error::Result;
use crate::providers::TokenUsage;

#[derive(Debug, Clone, FromRow)]
pub struct RunRow {
    pub id: Uuid,
    pub chat_id: Uuid,
    pub project_id: Uuid,
    pub user_fp: String,
    pub agent_id: String,
    pub agent_name: String,
    pub status: String,
    pub complexity: Option<String>,
    pub plan: Option<Json<Value>>,
    pub aggregate: Option<Json<Value>>,
    pub suspended: Option<Json<Value>>,
    pub final_text: Option<String>,
    pub error_code: Option<String>,
    pub error: Option<String>,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

macro_rules! run_sql {
    ($tail:literal) => {
        concat!(
            "SELECT id, chat_id, project_id, user_fp, agent_id, agent_name, status, complexity, plan, aggregate, \
             suspended, final_text, error_code, error, prompt_tokens, completion_tokens, started_at, finished_at \
             FROM runs ",
            $tail
        )
    };
}

pub struct NewRun<'a> {
    pub id: Uuid,
    pub chat_id: Uuid,
    pub project_id: Uuid,
    pub user_fp: &'a str,
    pub agent_id: &'a str,
    pub agent_name: &'a str,
    pub status: &'a str,
}

impl Store {
    pub async fn insert_run(&self, r: NewRun<'_>) -> Result<()> {
        sqlx::query(
            "INSERT INTO runs (id, chat_id, project_id, user_fp, agent_id, agent_name, status) \
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(r.id)
        .bind(r.chat_id)
        .bind(r.project_id)
        .bind(r.user_fp)
        .bind(r.agent_id)
        .bind(r.agent_name)
        .bind(r.status)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    pub async fn run(&self, id: Uuid) -> Result<Option<RunRow>> {
        Ok(sqlx::query_as(run_sql!("WHERE id = $1")).bind(id).fetch_optional(self.pool()).await?)
    }

    /// Runs live in the process that started them: after a restart nothing will finish them.
    pub async fn interrupt_stale_runs(&self) -> Result<u64> {
        sqlx::query(
            "UPDATE run_agents SET status = 'cancelled', finished_at = now() \
             WHERE status IN ('pending', 'running') \
             AND run_id IN (SELECT id FROM runs WHERE status <> 'awaiting_client_tool')",
        )
        .execute(self.pool())
        .await?;
        Ok(sqlx::query(
            "UPDATE runs SET status = 'interrupted', finished_at = now() \
             WHERE finished_at IS NULL AND status <> 'awaiting_client_tool'",
        )
        .execute(self.pool())
        .await?
        .rows_affected())
    }

    pub async fn set_run_plan(&self, id: Uuid, complexity: &str, plan: &Value) -> Result<()> {
        sqlx::query("UPDATE runs SET complexity = $2, plan = $3 WHERE id = $1")
            .bind(id)
            .bind(complexity)
            .bind(super::clean_json(plan))
            .execute(self.pool())
            .await?;
        Ok(())
    }

    pub async fn set_run_aggregate(&self, id: Uuid, aggregate: &Value) -> Result<()> {
        sqlx::query("UPDATE runs SET aggregate = $2 WHERE id = $1")
            .bind(id)
            .bind(super::clean_json(aggregate))
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// One planned agent, `pending`.
    #[allow(clippy::too_many_arguments)]
    pub async fn insert_run_agent(
        &self,
        run_id: Uuid,
        step: i32,
        role: &str,
        allowed_tools: &[String],
        wait_for: &[i32],
        blocks: bool,
    ) -> Result<Uuid> {
        let id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO run_agents (id, run_id, step, role, status, allowed_tools, wait_for, blocks) \
             VALUES ($1, $2, $3, $4, 'pending', $5, $6, $7)",
        )
        .bind(id)
        .bind(run_id)
        .bind(step)
        .bind(role)
        .bind(allowed_tools)
        .bind(wait_for)
        .bind(blocks)
        .execute(self.pool())
        .await?;
        Ok(id)
    }

    pub async fn start_run_agent(&self, id: Uuid, model_id: Uuid, model_name: &str) -> Result<()> {
        sqlx::query(
            "UPDATE run_agents SET status = 'running', model_id = $2, model_name = $3, started_at = now() \
             WHERE id = $1",
        )
        .bind(id)
        .bind(model_id)
        .bind(model_name)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// Agents a stopped or failed run left behind.
    pub async fn close_open_agents(&self, run_id: Uuid) -> Result<()> {
        sqlx::query(
            "UPDATE run_agents SET status = 'cancelled', finished_at = now() \
             WHERE run_id = $1 AND status IN ('pending', 'running')",
        )
        .bind(run_id)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    pub async fn finish_run_agent(
        &self,
        id: Uuid,
        status: &str,
        output: Option<&str>,
        error: Option<&str>,
    ) -> Result<()> {
        sqlx::query("UPDATE run_agents SET status = $2, output = $3, error = $4, finished_at = now() WHERE id = $1")
            .bind(id)
            .bind(status)
            .bind(output.map(|s| s.replace('\0', "")))
            .bind(error)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    pub async fn suspend_run(&self, id: Uuid, state: &Value) -> Result<()> {
        sqlx::query("UPDATE runs SET suspended = $2 WHERE id = $1")
            .bind(id)
            .bind(super::clean_json(state))
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// The run of a chat that waits for client tool results.
    pub async fn awaiting_run(&self, chat_id: Uuid) -> Result<Option<RunRow>> {
        Ok(sqlx::query_as(run_sql!(
            "WHERE chat_id = $1 AND status = 'awaiting_client_tool' ORDER BY started_at DESC LIMIT 1"
        ))
        .bind(chat_id)
        .fetch_optional(self.pool())
        .await?)
    }

    /// Take a waiting run over; `false` when someone else already did.
    pub async fn claim_run(&self, id: Uuid, status: &str) -> Result<bool> {
        Ok(sqlx::query(
            "UPDATE runs SET status = $2, suspended = NULL, finished_at = NULL \
             WHERE id = $1 AND status = 'awaiting_client_tool'",
        )
        .bind(id)
        .bind(status)
        .execute(self.pool())
        .await?
        .rows_affected()
            > 0)
    }

    pub async fn set_run_status(&self, id: Uuid, status: &str) -> Result<()> {
        sqlx::query("UPDATE runs SET status = $2 WHERE id = $1").bind(id).bind(status).execute(self.pool()).await?;
        Ok(())
    }

    /// Record the end of a run (or its suspension, when `finished` is false).
    #[allow(clippy::too_many_arguments)]
    pub async fn finish_run(
        &self,
        id: Uuid,
        status: &str,
        final_text: Option<&str>,
        error_code: Option<&str>,
        error: Option<&str>,
        usage: TokenUsage,
        finished: bool,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE runs SET status = $2, final_text = $3, error_code = $4, error = $5, prompt_tokens = $6, \
             completion_tokens = $7, finished_at = CASE WHEN $8 THEN now() END WHERE id = $1",
        )
        .bind(id)
        .bind(status)
        .bind(final_text)
        .bind(error_code)
        .bind(error)
        .bind(i64::try_from(usage.prompt_tokens).unwrap_or(i64::MAX))
        .bind(i64::try_from(usage.completion_tokens).unwrap_or(i64::MAX))
        .bind(finished)
        .execute(self.pool())
        .await?;
        Ok(())
    }
}
