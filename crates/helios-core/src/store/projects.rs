//! Projects, their conversations' ownership, the active conversation and pending collection
//! deletions (docs/PROJECTS.md).

use chrono::{DateTime, Utc};
use sqlx::FromRow;
use uuid::Uuid;

use super::Store;
use super::chats::ChatRow;
use crate::error::Result;

#[derive(Debug, Clone, FromRow)]
pub struct ProjectRow {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    /// Gravity user id; `None` for projects from before projects had owners.
    pub owner_id: Option<i64>,
    pub owner_name: String,
    pub agent_id: Option<String>,
    pub agent_name: Option<String>,
    pub orchestrator_agent_id: Option<String>,
    pub orchestrator_agent_name: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

macro_rules! project_sql {
    ($tail:literal) => {
        concat!(
            "SELECT id, name, description, owner_id, owner_name, agent_id, agent_name, orchestrator_agent_id, \
             orchestrator_agent_name, created_at, updated_at FROM projects ",
            $tail
        )
    };
}

macro_rules! chat_sql {
    ($tail:literal) => {
        concat!(
            "SELECT id, project_id, user_fp, agent_id, agent_name, title, collection, persona_hash, created_at, \
             updated_at FROM chats ",
            $tail
        )
    };
}
pub(crate) use chat_sql;

impl Store {
    /// Fails with a conflict when the owner already has a project of that name.
    pub async fn insert_project(&self, p: &ProjectRow) -> Result<()> {
        sqlx::query(
            "INSERT INTO projects (id, name, description, owner_id, owner_name, agent_id, agent_name, \
             orchestrator_agent_id, orchestrator_agent_name) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .bind(p.id)
        .bind(&p.name)
        .bind(&p.description)
        .bind(p.owner_id)
        .bind(&p.owner_name)
        .bind(&p.agent_id)
        .bind(&p.agent_name)
        .bind(&p.orchestrator_agent_id)
        .bind(&p.orchestrator_agent_name)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    pub async fn update_project(&self, p: &ProjectRow) -> Result<()> {
        sqlx::query(
            "UPDATE projects SET name = $2, description = $3, agent_id = $4, agent_name = $5, \
             orchestrator_agent_id = $6, orchestrator_agent_name = $7, updated_at = now() WHERE id = $1",
        )
        .bind(p.id)
        .bind(&p.name)
        .bind(&p.description)
        .bind(&p.agent_id)
        .bind(&p.agent_name)
        .bind(&p.orchestrator_agent_id)
        .bind(&p.orchestrator_agent_name)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    pub async fn project(&self, id: Uuid) -> Result<Option<ProjectRow>> {
        Ok(sqlx::query_as(project_sql!("WHERE id = $1")).bind(id).fetch_optional(self.pool()).await?)
    }

    pub async fn project_by_name(&self, owner_id: i64, name: &str) -> Result<Option<ProjectRow>> {
        Ok(sqlx::query_as(project_sql!("WHERE owner_id = $1 AND lower(name) = lower($2)"))
            .bind(owner_id)
            .bind(name)
            .fetch_optional(self.pool())
            .await?)
    }

    /// One owner's projects, or everyone's with `None`; most recently changed first.
    pub async fn projects(&self, owner_id: Option<i64>) -> Result<Vec<ProjectRow>> {
        Ok(sqlx::query_as(project_sql!(
            "WHERE $1::bigint IS NULL OR owner_id = $1 ORDER BY updated_at DESC, created_at DESC, id"
        ))
        .bind(owner_id)
        .fetch_all(self.pool())
        .await?)
    }

    pub async fn conversation_counts(&self) -> Result<Vec<(Uuid, i64)>> {
        Ok(sqlx::query_as("SELECT project_id, count(*) FROM chats GROUP BY project_id").fetch_all(self.pool()).await?)
    }

    /// The conversations of a project, most recently used first.
    pub async fn project_chats(&self, project_id: Uuid) -> Result<Vec<ChatRow>> {
        Ok(sqlx::query_as(chat_sql!("WHERE project_id = $1 ORDER BY updated_at DESC, created_at DESC, id"))
            .bind(project_id)
            .fetch_all(self.pool())
            .await?)
    }

    pub async fn rename_chat(&self, id: Uuid, title: &str) -> Result<()> {
        sqlx::query("UPDATE chats SET title = $2, updated_at = now() WHERE id = $1")
            .bind(id)
            .bind(title)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    pub async fn set_chat_agent(&self, id: Uuid, agent_id: &str, agent_name: &str) -> Result<()> {
        sqlx::query("UPDATE chats SET agent_id = $2, agent_name = $3 WHERE id = $1")
            .bind(id)
            .bind(agent_id)
            .bind(agent_name)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    pub async fn set_persona_hash(&self, id: Uuid, hash: &str) -> Result<()> {
        sqlx::query("UPDATE chats SET persona_hash = $2 WHERE id = $1")
            .bind(id)
            .bind(hash)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    pub async fn active_chat(&self, user_id: i64) -> Result<Option<Uuid>> {
        Ok(sqlx::query_scalar("SELECT chat_id FROM active_conversations WHERE user_id = $1")
            .bind(user_id)
            .fetch_optional(self.pool())
            .await?)
    }

    pub async fn set_active_chat(&self, user_id: i64, chat_id: Uuid) -> Result<()> {
        sqlx::query(
            "INSERT INTO active_conversations (user_id, chat_id) VALUES ($1, $2) \
             ON CONFLICT (user_id) DO UPDATE SET chat_id = excluded.chat_id",
        )
        .bind(user_id)
        .bind(chat_id)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// Delete a conversation and, in the same transaction, queue its collection for deletion.
    pub async fn delete_chat(&self, id: Uuid) -> Result<()> {
        let mut tx = self.pool().begin().await?;
        sqlx::query(
            "INSERT INTO collection_deletions (collection) SELECT collection FROM chats WHERE id = $1 \
             ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM chats WHERE id = $1").bind(id).execute(&mut *tx).await?;
        // Everything else cascades from the chat; trace events have no foreign key. After the chat,
        // so that a batch being written right now is committed and seen (`insert_events`).
        sqlx::query("DELETE FROM trace_events WHERE chat_id = $1").bind(id).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Delete a project with its conversations, queueing every collection.
    pub async fn delete_project(&self, id: Uuid) -> Result<()> {
        let mut tx = self.pool().begin().await?;
        sqlx::query(
            "INSERT INTO collection_deletions (collection) SELECT DISTINCT collection FROM chats \
             WHERE project_id = $1 ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM projects WHERE id = $1").bind(id).execute(&mut *tx).await?;
        sqlx::query("DELETE FROM trace_events WHERE project_id = $1").bind(id).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Queued collections, each with whether a conversation still uses it.
    pub async fn collection_deletions(&self) -> Result<Vec<(String, bool)>> {
        Ok(sqlx::query_as(
            "SELECT d.collection, EXISTS (SELECT 1 FROM chats c WHERE c.collection = d.collection) \
             FROM collection_deletions d ORDER BY d.requested_at",
        )
        .fetch_all(self.pool())
        .await?)
    }

    pub async fn forget_collection_deletion(&self, collection: &str) -> Result<()> {
        sqlx::query("DELETE FROM collection_deletions WHERE collection = $1")
            .bind(collection)
            .execute(self.pool())
            .await?;
        Ok(())
    }
}
