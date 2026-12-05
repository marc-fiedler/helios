//! A router over a real core with a fake Gravity and a throwaway database.

#![allow(dead_code)]

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use helios_core::mcp::secrets::EnvSecretResolver;
use helios_core::memory::Timing;
use helios_core::orchestrator::settings::OrchestratorUpdate;
use helios_core::providers::ProviderKind;
use helios_core::providers::admin::{NewModel, NewProvider};
use helios_core::testing::catalog::FakeCatalog;
use helios_core::testing::gravity_server::{SNAKENET_TOKEN, spawn};
use helios_core::testing::memory::FakeMemory;
use helios_core::testing::scripted::{ScriptedFactory, ScriptedProvider};
use helios_core::{Config, Dependencies, Helios};
use serde_json::Value;
use sqlx::migrate::MigrateDatabase;
use tower::ServiceExt;

pub struct TestApp {
    pub router: Router,
    pub core: Arc<Helios>,
    pub memory: Arc<FakeMemory>,
    database_url: String,
}

pub async fn app(catalog: FakeCatalog, extra: &[(&str, &str)]) -> TestApp {
    app_with(catalog, None, extra).await
}

/// Like [`app`], with every provider replaced by the scripted one.
pub async fn app_with(
    catalog: FakeCatalog,
    scripted: Option<Arc<ScriptedProvider>>,
    extra: &[(&str, &str)],
) -> TestApp {
    let base = std::env::var("HELIOS_TEST_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://helios:helios@localhost:5432/helios_test".into());
    let server = base.rsplit_once('/').expect("database URL").0;
    let database_url = format!("{server}/helios_a_{}", uuid::Uuid::new_v4().simple());
    let gravity = spawn(Arc::new(catalog)).await;
    let mut values: Vec<(String, String)> = vec![
        ("HELIOS_DATABASE_URL".into(), database_url.clone()),
        ("HELIOS_SECRET_KEY".into(), "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=".into()),
        ("HELIOS_SNAKENET_TOKEN".into(), SNAKENET_TOKEN.into()),
        ("HELIOS_GRAVITY_GRPC_URL".into(), gravity),
    ];
    values.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    let config =
        Config::from_lookup(|key| values.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v.clone())).expect("config");
    let mut dependencies = Dependencies::from_config(&config).expect("dependencies");
    dependencies.secret_resolver = Arc::new(EnvSecretResolver::from_variables([(
        "HELIOS_NEBULA__JIRA__TOKEN".to_string(),
        "env-jira-token".to_string(),
    )]));
    let memory = Arc::new(FakeMemory::default());
    dependencies.memory = memory.clone();
    dependencies.memory_timing =
        Timing { debounce: Duration::from_millis(30), retries: vec![Duration::from_millis(30)] };
    if let Some(scripted) = scripted {
        dependencies.providers = Arc::new(ScriptedFactory(scripted));
    }
    let core = Helios::connect_with(config, dependencies).await.expect("connect");
    TestApp { router: helios_api::router(core.clone()), core, memory, database_url }
}

impl TestApp {
    pub async fn send(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> (StatusCode, Value) {
        let mut request = Request::builder().method(method).uri(path).header("content-type", "application/json");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response = self.router.clone().oneshot(request.body(Body::from(body.to_string())).unwrap()).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    /// Raw response: status, headers and the whole body as text.
    pub async fn raw(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> (StatusCode, axum::http::HeaderMap, String) {
        let mut request = Request::builder().method(method).uri(path).header("content-type", "application/json");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response = self.router.clone().oneshot(request.body(Body::from(body.to_string())).unwrap()).await.unwrap();
        let (status, headers) = (response.status(), response.headers().clone());
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, headers, String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Add a provider with the given models and save orchestrator settings using the first one.
    pub async fn configure(&self, models: &[(&str, bool)]) -> Vec<uuid::Uuid> {
        let provider = self
            .core
            .create_provider(NewProvider {
                kind: ProviderKind::Huggingface,
                name: "scripted".into(),
                config: Default::default(),
                credentials: [("token".to_string(), "hf_provider_secret_value".to_string())].into(),
                enabled: true,
            })
            .await
            .expect("provider");
        let mut ids = Vec::new();
        for (model_id, censored) in models {
            let model = NewModel {
                model_id: model_id.to_string(),
                display_name: None,
                censored: *censored,
                enabled: true,
                context_window: None,
            };
            ids.push(self.core.add_model(provider.id, model).await.expect("model").id);
        }
        let uncensored = ids.iter().zip(models).find(|(_, m)| !m.1).map(|(id, _)| *id);
        self.core
            .save_orchestrator_settings(OrchestratorUpdate {
                orchestrator_model_id: ids[0],
                system_prompt: "ORCHESTRATOR HOUSE RULES".into(),
                worker_model_id: ids.get(1).copied().filter(|id| Some(*id) != uncensored),
                uncensored_model_id: uncensored,
                protocol_skill: None,
            })
            .await
            .expect("settings");
        ids
    }

    /// Add an uncensored model to the provider and make it the configured uncensored model.
    pub async fn configure_more(&self, model_id: &str) {
        let provider = self.core.list_providers().await.expect("providers")[0].id;
        let model = NewModel {
            model_id: model_id.into(),
            display_name: None,
            censored: false,
            enabled: true,
            context_window: None,
        };
        let id = self.core.add_model(provider, model).await.expect("model").id;
        let mut settings = self.core.orchestrator_settings().await.expect("settings").settings.expect("configured");
        settings.uncensored_model_id = Some(id);
        self.core.save_orchestrator_settings(settings).await.expect("settings");
    }

    pub async fn pool(&self) -> sqlx::PgPool {
        sqlx::PgPool::connect(&self.database_url).await.expect("test database")
    }

    /// Wait until every queued transcript upload is done.
    pub async fn memory_settled(&self) {
        for _ in 0..200 {
            if self.core.memory_backlog() == 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the memory writer did not finish");
    }

    pub async fn drop_database(self) {
        let _ = sqlx::Postgres::force_drop_database(&self.database_url).await;
    }
}
