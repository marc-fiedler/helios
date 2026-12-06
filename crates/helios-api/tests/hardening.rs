//! Run limit, graceful shutdown, retention and the private-tool secret guard.

mod common;

use std::time::Duration;

use axum::http::StatusCode;
use helios_core::providers::Purpose;
use helios_core::testing::catalog::{FakeCatalog, GOOD_KEY, tool};
use helios_core::testing::scripted::{Script, ScriptedProvider, complex_plan, simple_plan, text};
use serde_json::{Value, json};

fn hanging_workers() -> std::sync::Arc<ScriptedProvider> {
    ScriptedProvider::new(|call, _| match call.purpose {
        Purpose::Plan => text(complex_plan(&[(1, &[], true)]).to_string()),
        Purpose::Worker => Script { hang: true, ..text("") },
        _ => text("ok"),
    })
}

async fn ask(app: &common::TestApp, key: &str, content: &str) -> (StatusCode, Value) {
    let body = json!({"model": "Research Assistant", "messages": [{"role": "user", "content": content}]});
    // A conversation has one task at a time, so each question gets its own project.
    let headers = [("x-access-key", key), ("x-helios-wait", "async"), ("x-helios-project", content)];
    app.send("POST", "/v1/chat/completions", &headers, &body.to_string()).await
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn each_caller_has_a_run_limit_and_shutdown_interrupts_what_remains() {
    let app =
        common::app_with(FakeCatalog::with_agent(), Some(hanging_workers()), &[("HELIOS_MAX_RUNS_PER_USER", "2")])
            .await;
    app.configure(&[("orchestrator", true)]).await;

    let (_, first) = ask(&app, GOOD_KEY, "one").await;
    let (status, _) = ask(&app, GOOD_KEY, "two").await;
    assert_eq!(status, StatusCode::OK);
    let (status, error) = ask(&app, GOOD_KEY, "three").await;
    assert_eq!((status, error["error"]["code"].as_str()), (StatusCode::TOO_MANY_REQUESTS, Some("rate_limited")));
    assert_eq!(error["error"]["type"], "rate_limit_error");
    let (status, _) = ask(&app, "good-key-other", "three").await;
    assert_eq!(status, StatusCode::OK, "another caller is not affected");
    let pool = app.pool().await;
    let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM runs").fetch_one(&pool).await.unwrap();
    assert_eq!(runs, 3, "the refused request left no run behind");

    app.core.shutdown(Duration::from_millis(200)).await;
    let statuses: Vec<String> = sqlx::query_scalar("SELECT status FROM runs").fetch_all(&pool).await.unwrap();
    assert_eq!(statuses, ["interrupted"; 3]);
    let agents: Vec<String> = sqlx::query_scalar("SELECT status FROM run_agents").fetch_all(&pool).await.unwrap();
    assert!(agents.iter().all(|s| s == "cancelled"), "{agents:?}");
    let text: String = sqlx::query_scalar("SELECT final_text FROM runs WHERE id = $1::uuid")
        .bind(first["helios"]["run_id"].as_str().unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(text.contains("shutting down"), "{text}");
    let (status, _) = ask(&app, GOOD_KEY, "late").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    pool.close().await;
    app.drop_database().await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn retention_deletes_old_details_but_keeps_runs() {
    let model = ScriptedProvider::new(|call, _| match call.purpose {
        Purpose::Plan => text(simple_plan().to_string()),
        _ => text("ok"),
    });
    let app = common::app_with(FakeCatalog::with_agent(), Some(model), &[("HELIOS_TRACE_RETENTION_DAYS", "7")]).await;
    app.configure(&[("orchestrator", true)]).await;
    ask(&app, GOOD_KEY, "hi").await;
    app.memory_settled().await;
    app.core.flush().await;
    let pool = app.pool().await;
    let count = |table: &'static str| {
        let pool = pool.clone();
        async move {
            let sql = match table {
                "trace_events" => "SELECT count(*) FROM trace_events",
                "llm_calls" => "SELECT count(*) FROM llm_calls",
                "runs" => "SELECT count(*) FROM runs",
                _ => "SELECT count(*) FROM messages",
            };
            sqlx::query_scalar::<_, i64>(sql).fetch_one(&pool).await.unwrap()
        }
    };
    app.core.apply_retention().await;
    assert!(count("trace_events").await > 0, "young rows stay");
    for sql in [
        "UPDATE trace_events SET ts = now() - interval '8 days'",
        "UPDATE llm_calls SET started_at = now() - interval '8 days'",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    app.core.apply_retention().await;
    assert_eq!((count("trace_events").await, count("llm_calls").await), (0, 0));
    assert_eq!(count("runs").await, 1);
    assert_eq!(count("messages").await, 2);
    pool.close().await;
    app.drop_database().await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_private_tool_cannot_pull_the_operators_secrets() {
    let mut private =
        tool("my-jira", "x", r#"{"url":"http://127.0.0.1:1/mcp","headers":{"A":"${Nebula.Jira.Token}"}}"#);
    private.meta.visibility = "private".into();
    let mut plan = simple_plan();
    plan["discovered_tools"] = json!([{"name": "my-jira", "purpose": "x"}]);
    plan["agents"][0]["allowed_tools"] = json!(["my-jira"]);
    let model = ScriptedProvider::new(move |_, _| text(plan.to_string()));
    let app =
        common::app_with(FakeCatalog { tools: vec![private], ..FakeCatalog::with_agent() }, Some(model), &[]).await;
    app.configure(&[("orchestrator", true)]).await;
    let body = json!({"model": "Research Assistant", "messages": [{"role": "user", "content": "x"}]});
    let (status, error) =
        app.send("POST", "/v1/chat/completions", &[("x-access-key", GOOD_KEY)], &body.to_string()).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{error}");
    assert!(error["error"]["message"].as_str().unwrap().contains("private"), "{error}");
    app.drop_database().await;
}
