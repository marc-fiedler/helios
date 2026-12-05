//! Shared setup of the live tests (`cargo test -- --ignored`).

use std::sync::Arc;

use helios_core::{Config, Helios};
use sqlx::migrate::MigrateDatabase;

pub const SECRET_KEY: &str = "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=";

/// Database server of the live tests; each test gets its own database.
pub fn base_url() -> String {
    std::env::var("HELIOS_TEST_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://helios:helios@localhost:5432/helios_test".into())
}

pub fn config(database: &str, extra: &[(&str, &str)]) -> Config {
    let base = base_url();
    let server = base.rsplit_once('/').expect("database URL").0.to_string();
    let url = format!("{server}/{database}");
    let extra: Vec<(String, String)> = extra.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    Config::from_lookup(move |key| {
        if let Some((_, v)) = extra.iter().find(|(k, _)| k == key) {
            return Some(v.clone());
        }
        match key {
            "HELIOS_DATABASE_URL" => Some(url.clone()),
            "HELIOS_SECRET_KEY" => Some(SECRET_KEY.into()),
            "HELIOS_SNAKENET_TOKEN" => Some("test-snakenet-token".into()),
            _ => None,
        }
    })
    .expect("test config")
}

/// A fresh, empty database. Drop it with [`drop_database`].
pub async fn fresh_database() -> String {
    format!("helios_t_{}", uuid::Uuid::new_v4().simple())
}

pub async fn drop_database(database: &str) {
    let url = config(database, &[]).database_url;
    let _ = sqlx::Postgres::force_drop_database(url.expose()).await;
}

pub async fn connect(config: Config) -> Arc<Helios> {
    Helios::connect(config).await.expect("connecting to the test database")
}
