//! Providers and their models.

use chrono::{DateTime, Utc};
use sqlx::FromRow;
use sqlx::types::Json;
use std::collections::BTreeMap;
use uuid::Uuid;

use super::Store;
use crate::error::Result;

#[derive(Debug, Clone, FromRow)]
pub struct ProviderRow {
    pub id: Uuid,
    pub kind: String,
    pub name: String,
    pub config: Json<BTreeMap<String, String>>,
    pub credentials_enc: Option<Vec<u8>>,
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, FromRow)]
pub struct ModelRow {
    pub id: Uuid,
    pub provider_id: Uuid,
    pub model_id: String,
    pub display_name: String,
    pub censored: bool,
    pub enabled: bool,
    pub context_window: Option<i32>,
    pub purposes: Vec<String>,
    pub complexities: Vec<String>,
}

macro_rules! provider_sql {
    ($tail:literal) => {
        concat!(
            "SELECT id, kind, name, config, credentials_enc, enabled, created_at, updated_at FROM providers ",
            $tail
        )
    };
}

macro_rules! model_sql {
    ($tail:literal) => {
        concat!(
            "SELECT id, provider_id, model_id, display_name, censored, enabled, context_window, purposes, complexities ",
            "FROM provider_models ",
            $tail
        )
    };
}

impl Store {
    pub async fn providers(&self) -> Result<Vec<ProviderRow>> {
        Ok(sqlx::query_as(provider_sql!("ORDER BY lower(name)")).fetch_all(self.pool()).await?)
    }

    pub async fn provider(&self, id: Uuid) -> Result<Option<ProviderRow>> {
        Ok(sqlx::query_as(provider_sql!("WHERE id = $1")).bind(id).fetch_optional(self.pool()).await?)
    }

    pub async fn insert_provider(&self, row: &ProviderRow) -> Result<()> {
        sqlx::query(
            "INSERT INTO providers (id, kind, name, config, credentials_enc, enabled) VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(row.id)
        .bind(&row.kind)
        .bind(&row.name)
        .bind(&row.config)
        .bind(&row.credentials_enc)
        .bind(row.enabled)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    pub async fn update_provider(&self, row: &ProviderRow) -> Result<()> {
        sqlx::query(
            "UPDATE providers SET name = $2, config = $3, credentials_enc = $4, enabled = $5, updated_at = now() \
             WHERE id = $1",
        )
        .bind(row.id)
        .bind(&row.name)
        .bind(&row.config)
        .bind(&row.credentials_enc)
        .bind(row.enabled)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    pub async fn delete_provider(&self, id: Uuid) -> Result<bool> {
        Ok(sqlx::query("DELETE FROM providers WHERE id = $1").bind(id).execute(self.pool()).await?.rows_affected() > 0)
    }

    pub async fn models(&self) -> Result<Vec<ModelRow>> {
        Ok(sqlx::query_as(model_sql!("ORDER BY lower(display_name), model_id")).fetch_all(self.pool()).await?)
    }

    pub async fn provider_models(&self, provider_id: Uuid) -> Result<Vec<ModelRow>> {
        Ok(sqlx::query_as(model_sql!("WHERE provider_id = $1 ORDER BY lower(display_name), model_id"))
            .bind(provider_id)
            .fetch_all(self.pool())
            .await?)
    }

    pub async fn model(&self, id: Uuid) -> Result<Option<ModelRow>> {
        Ok(sqlx::query_as(model_sql!("WHERE id = $1")).bind(id).fetch_optional(self.pool()).await?)
    }

    pub async fn insert_model(&self, row: &ModelRow) -> Result<()> {
        sqlx::query(
            "INSERT INTO provider_models (id, provider_id, model_id, display_name, censored, enabled, context_window, \
             purposes, complexities) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .bind(row.id)
        .bind(row.provider_id)
        .bind(&row.model_id)
        .bind(&row.display_name)
        .bind(row.censored)
        .bind(row.enabled)
        .bind(row.context_window)
        .bind(&row.purposes)
        .bind(&row.complexities)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    pub async fn update_model(&self, row: &ModelRow) -> Result<()> {
        sqlx::query(
            "UPDATE provider_models SET display_name = $2, censored = $3, enabled = $4, context_window = $5, \
             purposes = $6, complexities = $7, updated_at = now() WHERE id = $1",
        )
        .bind(row.id)
        .bind(&row.display_name)
        .bind(row.censored)
        .bind(row.enabled)
        .bind(row.context_window)
        .bind(&row.purposes)
        .bind(&row.complexities)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    pub async fn delete_model(&self, id: Uuid) -> Result<bool> {
        Ok(sqlx::query("DELETE FROM provider_models WHERE id = $1")
            .bind(id)
            .execute(self.pool())
            .await?
            .rows_affected()
            > 0)
    }

    /// Model ids the orchestrator settings point at.
    pub async fn models_in_settings(&self) -> Result<Vec<Uuid>> {
        Ok(sqlx::query_scalar("SELECT orchestrator_model_id FROM orchestrator_settings").fetch_all(self.pool()).await?)
    }
}
