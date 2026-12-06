//! Projects, chats and the visible transcript.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::FromRow;
use sqlx::types::Json;
use uuid::Uuid;

use super::Store;
use crate::error::Result;

#[derive(Debug, Clone, FromRow)]
pub struct ProjectRow {
    pub id: Uuid,
    pub name: String,
    pub collection: String,
}

#[derive(Debug, Clone, FromRow)]
pub struct ChatRow {
    pub id: Uuid,
    pub project_id: Uuid,
    pub user_fp: String,
    pub agent_id: String,
    pub agent_name: String,
    pub title: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, FromRow)]
pub struct MessageRow {
    pub seq: i32,
    pub role: String,
    pub content: Json<Value>,
    pub tool_calls: Option<Json<Value>>,
    pub tool_call_id: Option<String>,
    pub run_id: Option<Uuid>,
    pub content_hash: String,
    pub created_at: DateTime<Utc>,
}

/// A picture that belongs to a message but is not part of its content.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredPicture {
    pub content_type: String,
    pub data: Vec<u8>,
}

/// A message about to be stored.
#[derive(Debug, Clone)]
pub struct NewMessage {
    pub role: &'static str,
    pub content: Value,
    pub tool_calls: Option<Value>,
    pub tool_call_id: Option<String>,
    pub content_hash: String,
    pub pictures: Vec<StoredPicture>,
}

impl Store {
    /// Get or create a project; names are case-insensitive and keep their first spelling.
    /// The flag says whether it was created.
    pub async fn ensure_project(&self, name: &str, prefix: &str) -> Result<(ProjectRow, bool)> {
        let created = sqlx::query(
            "INSERT INTO projects (id, name, collection) VALUES ($1, $2, $3) ON CONFLICT (lower(name)) DO NOTHING",
        )
        .bind(Uuid::new_v4())
        .bind(name)
        .bind(format!("{prefix}{name}"))
        .execute(self.pool())
        .await?
        .rows_affected()
            > 0;
        let row = sqlx::query_as("SELECT id, name, collection FROM projects WHERE lower(name) = lower($1)")
            .bind(name)
            .fetch_one(self.pool())
            .await?;
        Ok((row, created))
    }

    pub async fn project(&self, id: Uuid) -> Result<Option<ProjectRow>> {
        Ok(sqlx::query_as("SELECT id, name, collection FROM projects WHERE id = $1")
            .bind(id)
            .fetch_optional(self.pool())
            .await?)
    }

    pub async fn chat(&self, id: Uuid) -> Result<Option<ChatRow>> {
        Ok(sqlx::query_as(
            "SELECT id, project_id, user_fp, agent_id, agent_name, title, created_at, updated_at \
             FROM chats WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(self.pool())
        .await?)
    }

    /// Insert the chat unless it exists; the flag says whether it was created.
    pub async fn insert_chat(&self, c: &ChatRow) -> Result<bool> {
        Ok(sqlx::query(
            "INSERT INTO chats (id, project_id, user_fp, agent_id, agent_name, title) VALUES ($1, $2, $3, $4, $5, $6) \
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(c.id)
        .bind(c.project_id)
        .bind(&c.user_fp)
        .bind(&c.agent_id)
        .bind(&c.agent_name)
        .bind(&c.title)
        .execute(self.pool())
        .await?
        .rows_affected()
            > 0)
    }

    /// Remember that the answer of `run_id` has not reached the client yet.
    pub async fn set_pending(&self, chat_id: Uuid, run_id: Uuid) -> Result<()> {
        sqlx::query("UPDATE chats SET pending_run_id = $2 WHERE id = $1")
            .bind(chat_id)
            .bind(run_id)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    pub async fn clear_pending(&self, chat_id: Uuid, run_id: Uuid) -> Result<()> {
        sqlx::query("UPDATE chats SET pending_run_id = NULL WHERE id = $1 AND pending_run_id = $2")
            .bind(chat_id)
            .bind(run_id)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// Claim the undelivered answer; concurrent requests cannot both get it.
    pub async fn take_pending(&self, chat_id: Uuid) -> Result<Option<(Uuid, String)>> {
        let mut tx = self.pool().begin().await?;
        let pending: Option<Uuid> = sqlx::query_scalar("SELECT pending_run_id FROM chats WHERE id = $1 FOR UPDATE")
            .bind(chat_id)
            .fetch_optional(&mut *tx)
            .await?
            .flatten();
        let Some(run_id) = pending else { return Ok(None) };
        sqlx::query("UPDATE chats SET pending_run_id = NULL WHERE id = $1").bind(chat_id).execute(&mut *tx).await?;
        let text: Option<String> = sqlx::query_scalar("SELECT final_text FROM runs WHERE id = $1")
            .bind(run_id)
            .fetch_optional(&mut *tx)
            .await?
            .flatten();
        tx.commit().await?;
        Ok(text.map(|text| (run_id, text)))
    }

    pub async fn messages(&self, chat_id: Uuid) -> Result<Vec<MessageRow>> {
        Ok(sqlx::query_as(
            "SELECT seq, role, content, tool_calls, tool_call_id, run_id, content_hash, created_at \
             FROM messages WHERE chat_id = $1 ORDER BY seq",
        )
        .bind(chat_id)
        .fetch_all(self.pool())
        .await?)
    }

    /// The pictures of the chat's messages, by the message's position.
    pub async fn message_pictures(&self, chat_id: Uuid) -> Result<HashMap<i32, Vec<StoredPicture>>> {
        let rows: Vec<(i32, String, Vec<u8>)> = sqlx::query_as(
            "SELECT m.seq, p.content_type, p.data FROM message_pictures p JOIN messages m ON m.id = p.message_id \
             WHERE m.chat_id = $1 ORDER BY m.seq, p.position",
        )
        .bind(chat_id)
        .fetch_all(self.pool())
        .await?;
        let mut pictures: HashMap<i32, Vec<StoredPicture>> = HashMap::new();
        for (seq, content_type, data) in rows {
            pictures.entry(seq).or_default().push(StoredPicture { content_type, data });
        }
        Ok(pictures)
    }

    /// Atomically drop everything from position `keep` and append `new` after it. The chat row is
    /// locked so concurrent turns cannot interleave.
    pub async fn write_messages(
        &self,
        chat_id: Uuid,
        run_id: Uuid,
        keep: Option<i32>,
        new: &[NewMessage],
    ) -> Result<()> {
        let mut tx = self.pool().begin().await?;
        sqlx::query("UPDATE chats SET updated_at = now() WHERE id = $1").bind(chat_id).execute(&mut *tx).await?;
        if let Some(keep) = keep {
            sqlx::query("DELETE FROM messages WHERE chat_id = $1 AND seq >= $2")
                .bind(chat_id)
                .bind(keep)
                .execute(&mut *tx)
                .await?;
        }
        let mut seq: i32 = sqlx::query_scalar("SELECT coalesce(max(seq) + 1, 0) FROM messages WHERE chat_id = $1")
            .bind(chat_id)
            .fetch_one(&mut *tx)
            .await?;
        for m in new {
            let id = Uuid::now_v7();
            sqlx::query(
                "INSERT INTO messages (id, chat_id, seq, role, content, tool_calls, tool_call_id, run_id, content_hash) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
            )
            .bind(id)
            .bind(chat_id)
            .bind(seq)
            .bind(m.role)
            .bind(Json(&m.content))
            .bind(m.tool_calls.as_ref().map(Json))
            .bind(&m.tool_call_id)
            .bind(run_id)
            .bind(&m.content_hash)
            .execute(&mut *tx)
            .await?;
            for (position, picture) in (0i32..).zip(&m.pictures) {
                sqlx::query(
                    "INSERT INTO message_pictures (message_id, position, content_type, data) VALUES ($1, $2, $3, $4)",
                )
                .bind(id)
                .bind(position)
                .bind(&picture.content_type)
                .bind(&picture.data)
                .execute(&mut *tx)
                .await?;
            }
            seq += 1;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Topics of this user's earlier turns in the project, most recently used first.
    pub async fn known_topics(&self, project_id: Uuid, user_fp: &str) -> Result<Vec<String>> {
        Ok(sqlx::query_scalar(
            "SELECT t.topic FROM runs r, jsonb_array_elements_text(r.plan -> 'topics') AS t(topic) \
             WHERE r.project_id = $1 AND r.user_fp = $2 AND jsonb_typeof(r.plan -> 'topics') = 'array' \
             GROUP BY t.topic ORDER BY max(r.started_at) DESC, t.topic LIMIT 40",
        )
        .bind(project_id)
        .bind(user_fp)
        .fetch_all(self.pool())
        .await?)
    }

    /// The topics each planned run of the chat was about.
    pub async fn run_topics(&self, chat_id: Uuid) -> Result<HashMap<Uuid, Vec<String>>> {
        let rows: Vec<(Uuid, Json<Vec<String>>)> = sqlx::query_as(
            "SELECT id, plan -> 'topics' FROM runs WHERE chat_id = $1 AND jsonb_typeof(plan -> 'topics') = 'array'",
        )
        .bind(chat_id)
        .fetch_all(self.pool())
        .await?;
        Ok(rows.into_iter().map(|(id, topics)| (id, topics.0)).collect())
    }

    /// Hash of every turn Singularity already has, by the turn's position.
    pub async fn memory_turns(&self, chat_id: Uuid) -> Result<HashMap<i32, String>> {
        let rows: Vec<(i32, String)> = sqlx::query_as("SELECT seq, hash FROM memory_turns WHERE chat_id = $1")
            .bind(chat_id)
            .fetch_all(self.pool())
            .await?;
        Ok(rows.into_iter().collect())
    }

    pub async fn set_memory_turn(&self, chat_id: Uuid, seq: i32, hash: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO memory_turns (chat_id, seq, hash) VALUES ($1, $2, $3) \
             ON CONFLICT (chat_id, seq) DO UPDATE SET hash = excluded.hash",
        )
        .bind(chat_id)
        .bind(seq)
        .bind(hash)
        .execute(self.pool())
        .await?;
        Ok(())
    }
}
