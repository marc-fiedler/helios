//! The single `orchestrator_settings` row.

use chrono::{DateTime, Utc};
use sqlx::FromRow;
use uuid::Uuid;

use super::Store;
use crate::error::Result;

#[derive(Debug, Clone, FromRow)]
pub struct SettingsRow {
    pub orchestrator_model_id: Uuid,
    pub system_prompt: String,
    pub protocol_skill: Option<String>,
    pub updated_at: DateTime<Utc>,
}

impl Store {
    pub async fn settings(&self) -> Result<Option<SettingsRow>> {
        Ok(sqlx::query_as(
            "SELECT orchestrator_model_id, system_prompt, protocol_skill, updated_at FROM orchestrator_settings WHERE id = 1",
        )
        .fetch_optional(self.pool())
        .await?)
    }

    pub async fn save_settings(&self, s: &SettingsRow) -> Result<()> {
        sqlx::query(
            "INSERT INTO orchestrator_settings (id, orchestrator_model_id, system_prompt, protocol_skill) \
             VALUES (1, $1, $2, $3) ON CONFLICT (id) DO UPDATE SET orchestrator_model_id = $1, system_prompt = $2, \
             protocol_skill = $3, updated_at = now()",
        )
        .bind(s.orchestrator_model_id)
        .bind(&s.system_prompt)
        .bind(&s.protocol_skill)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    pub async fn delete_settings(&self) -> Result<()> {
        sqlx::query("DELETE FROM orchestrator_settings WHERE id = 1").execute(self.pool()).await?;
        Ok(())
    }
}
