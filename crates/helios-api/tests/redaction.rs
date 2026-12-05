//! The redaction audit: a COMPLEX run that is handed every secret from every direction, after
//! which no table and no log line may contain one of them. (Own test binary: it installs the
//! global log subscriber.)

mod common;

use std::io::Write;
use std::sync::{Arc, Mutex};

use axum::http::StatusCode;
use helios_core::providers::{Purpose, Role};
use helios_core::testing::catalog::{FakeCatalog, tool};
use helios_core::testing::mcp_server::{Seen, spawn};
use helios_core::testing::scripted::{ScriptedProvider, complex_plan, text, tool_call};
use serde_json::json;
use tracing_subscriber::EnvFilter;

const ACCESS_KEY: &str = "good-key-AUDIT-ACCESS-7781";
const PROVIDER_TOKEN: &str = "hf_provider_secret_value";
const NEBULA_VALUE: &str = "env-jira-token";
const SNAKENET: &str = "test-snakenet-token";
const ADMIN: &str = "audit-admin-token";
const SECRETS: [&str; 5] = [ACCESS_KEY, PROVIDER_TOKEN, NEBULA_VALUE, SNAKENET, ADMIN];

#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl Write for Logs {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn no_secret_reaches_a_table_or_a_log_line() {
    let logs = Logs::default();
    let writer = logs.clone();
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::new(helios_core::log_filter("debug,rmcp=trace")))
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .init();

    let seen = Arc::new(Seen::default());
    let url = spawn(seen.clone()).await;
    let body = json!({"url": url, "headers": {"Authorization": "Bearer ${Nebula.Jira.Token}"}}).to_string();
    let catalog = FakeCatalog { tools: vec![tool("jira", "incidents", &body)], ..FakeCatalog::with_agent() };

    let everything = SECRETS.join(" ");
    let echo = everything.clone();
    let mut plan = complex_plan(&[(1, &[], false), (2, &[1], true)]);
    plan["discovered_tools"] = json!([{"name": "jira", "purpose": format!("search {echo}")}]);
    plan["agents"][0]["allowed_tools"] = json!(["jira"]);
    plan["reasoning"] = json!(format!("reasoning mentions {echo}"));
    let model = ScriptedProvider::new(move |call, _| {
        let done = call.messages.iter().any(|m| m.role == Role::Tool);
        match call.purpose {
            Purpose::Plan => text(plan.to_string()),
            // The tool arguments and, through the server's echo, its result carry the secrets.
            Purpose::Worker if !done && !call.tools.is_empty() => tool_call("jira__search", json!({"query": echo})),
            _ => text(format!("output with {echo}")),
        }
    });
    let app = common::app_with(catalog, Some(model), &[("HELIOS_ADMIN_TOKEN", ADMIN)]).await;
    app.configure(&[("orchestrator", true)]).await;

    let request = json!({"model": "Research Assistant",
        "messages": [{"role": "system", "content": everything}, {"role": "user", "content": format!("{everything} please")}],
        "user": ACCESS_KEY});
    let (status, completion) =
        app.send("POST", "/v1/chat/completions", &[("x-access-key", ACCESS_KEY)], &request.to_string()).await;
    assert_eq!(status, StatusCode::OK, "{completion}");
    assert_eq!(completion["helios"]["status"], "completed", "{completion}");
    assert!(!seen.searches.lock().unwrap().is_empty(), "the tool was really called");
    app.memory_settled().await;
    app.core.flush().await;

    let pool = app.pool().await;
    let tables: Vec<String> =
        sqlx::query_scalar("SELECT table_name::text FROM information_schema.tables WHERE table_schema = 'public'")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert!(tables.len() >= 12, "{tables:?}");
    let mut rows_checked = 0;
    for table in &tables {
        let sql = format!("SELECT row_to_json(t)::text FROM {table} t");
        let rows: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql)).fetch_all(&pool).await.unwrap();
        rows_checked += rows.len();
        for row in rows {
            for secret in SECRETS {
                assert!(!row.contains(secret), "{secret} in table {table}: {row}");
            }
        }
    }
    assert!(rows_checked > 30, "the run left rows to check ({rows_checked})");
    // The memory upload is derived from the stored transcript.
    let uploaded = format!("{:?}", app.memory.dialogs());
    let logged = String::from_utf8_lossy(&logs.0.lock().unwrap()).into_owned();
    assert!(logged.contains("run finished"));
    for secret in SECRETS {
        assert!(!uploaded.contains(secret), "{secret} sent to Singularity");
        let hit = logged.lines().find(|l| l.contains(secret)).map(|l| l.chars().take(600).collect::<String>());
        assert!(hit.is_none(), "{secret} in the logs: {hit:?}");
    }
    pool.close().await;
    app.drop_database().await;
}
