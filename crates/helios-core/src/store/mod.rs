//! PostgreSQL repository. All SQL lives under this module, one file per aggregate.
//!
//! sqlx only accepts `'static` SQL: queries are literals, never `format!`.

pub mod calls;
pub mod chats;
pub mod dashboard;
pub mod projects;
pub mod providers;
pub mod runs;
pub mod settings;
pub mod stats;
pub mod traces;

use sqlx::migrate::MigrateDatabase;
use sqlx::postgres::{PgPool, PgPoolOptions};

use crate::config::Config;
use crate::error::{Error, Result};

pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations");

#[derive(Clone)]
pub struct Store {
    pool: PgPool,
}

impl From<sqlx::Error> for Error {
    fn from(err: sqlx::Error) -> Self {
        match &err {
            sqlx::Error::RowNotFound => Error::NotFound("not found".into()),
            sqlx::Error::Database(db) if db.is_unique_violation() => {
                Error::Conflict("an entry with this name already exists".into())
            }
            sqlx::Error::Database(db) if db.is_foreign_key_violation() => {
                Error::Conflict("the entry is still referenced elsewhere".into())
            }
            sqlx::Error::Database(db) if db.is_check_violation() => {
                Error::InvalidInput("a value is outside the allowed range".into())
            }
            _ => Error::Database(err.to_string()),
        }
    }
}

impl Store {
    /// Connect, creating the database when it is missing, and apply pending migrations.
    pub async fn connect(config: &Config) -> Result<Self> {
        let url = config.database_url.expose();
        if !sqlx::Postgres::database_exists(url).await? {
            tracing::info!("database does not exist; creating it");
            // Another instance may have created it meanwhile.
            if let Err(e) = sqlx::Postgres::create_database(url).await
                && !sqlx::Postgres::database_exists(url).await?
            {
                return Err(e.into());
            }
        }
        let pool = PgPoolOptions::new().max_connections(config.database_max_connections).connect(url).await?;
        MIGRATOR.run(&pool).await.map_err(|e| Error::Database(format!("migration failed: {e}")))?;
        Ok(Self { pool })
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Version of the newest applied migration; fails when PostgreSQL is unreachable.
    pub async fn migration_version(&self) -> Result<i64> {
        let version: Option<i64> =
            sqlx::query_scalar("SELECT max(version) FROM _sqlx_migrations WHERE success").fetch_one(&self.pool).await?;
        Ok(version.unwrap_or(0))
    }
}

/// A JSON value ready to bind to a `jsonb` column. PostgreSQL rejects `\u0000` in `jsonb`
/// ("unsupported Unicode escape sequence") and models/tools do emit it, so NULs are dropped from
/// every string and key instead of failing the whole turn.
pub(crate) fn clean_json(value: &serde_json::Value) -> sqlx::types::Json<serde_json::Value> {
    use serde_json::Value;
    fn strip(value: &Value) -> Value {
        match value {
            Value::String(s) if s.contains('\0') => Value::String(s.replace('\0', "")),
            Value::Array(items) => Value::Array(items.iter().map(strip).collect()),
            Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.replace('\0', ""), strip(v))).collect()),
            other => other.clone(),
        }
    }
    sqlx::types::Json(strip(value))
}
