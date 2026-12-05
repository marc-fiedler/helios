//! Provider statistics and the dashboard against seeded rows.

mod common;

use axum::http::StatusCode;
use helios_core::testing::catalog::FakeCatalog;
use serde_json::{Value, json};

async fn seed_call(pool: &sqlx::PgPool, provider: &str, model: &str, hours_ago: i32, tps: f32, status: &str) {
    sqlx::query(
        "INSERT INTO llm_calls (id, provider_id, provider_name, model_name, purpose, prompt_tokens, completion_tokens, \
         ttft_ms, latency_ms, tokens_per_sec, status, error, started_at) \
         VALUES (gen_random_uuid(), $1::uuid, 'p', $2, 'worker', 100, 10, 200, 900, $3, $4, \
         CASE WHEN $4 = 'ok' THEN NULL ELSE 'broke' END, now() - make_interval(hours => $5))",
    )
    .bind(provider)
    .bind(model)
    .bind(tps)
    .bind(status)
    .bind(hours_ago)
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn windows_percentiles_and_quota_staleness() {
    let app = common::app(FakeCatalog::with_agent(), &[("HELIOS_QUOTA_POLL_SECS", "60")]).await;
    app.configure(&[("m", true)]).await;
    let (_, providers) = app.send("GET", "/api/v1/providers", &[], "").await;
    let id = providers[0]["id"].as_str().unwrap().to_string();

    // Before any call: zeros, no quota.
    let (status, empty) = app.send("GET", &format!("/api/v1/providers/{id}/stats"), &[], "").await;
    assert_eq!(status, StatusCode::OK, "{empty}");
    assert_eq!(empty["usage"]["calls_total"], 0);
    assert_eq!(empty["quota"], Value::Null);
    assert_eq!(empty["quota_kind"], "credits");
    assert_eq!(empty["tokens_per_day"].as_array().unwrap().len(), 14);

    let pool = app.pool().await;
    seed_call(&pool, &id, "a", 1, 10.0, "ok").await;
    seed_call(&pool, &id, "a", 2, 20.0, "error").await;
    seed_call(&pool, &id, "b", 48, 30.0, "ok").await;
    seed_call(&pool, &id, "b", 24 * 10, 90.0, "ok").await;

    let (_, stats) = app.send("GET", &format!("/api/v1/providers/{id}/stats"), &[], "").await;
    let usage = &stats["usage"];
    assert_eq!(
        (usage["calls_24h"].as_i64(), usage["calls_7d"].as_i64(), usage["calls_total"].as_i64()),
        (Some(2), Some(3), Some(4))
    );
    assert_eq!(usage["errors_24h"], 1);
    assert_eq!(usage["tokens_24h"], 220);
    assert_eq!(usage["tokens_7d"], 330);
    assert_eq!(usage["avg_tokens_per_sec"], 20.0);
    assert!((usage["p95_tokens_per_sec"].as_f64().unwrap() - 29.0).abs() < 0.01, "{usage}");
    assert_eq!(usage["avg_ttft_ms"], 200.0);
    assert_eq!(stats["top_models"][0], json!({"name": "a", "calls": 2, "tokens": 220}));
    assert_eq!(stats["last_error"]["message"], "broke");
    assert_eq!(stats["recent_calls"].as_array().unwrap().len(), 4);
    let day_total: i64 =
        stats["tokens_per_day"].as_array().unwrap().iter().map(|d| d["tokens"].as_i64().unwrap()).sum();
    assert_eq!(day_total, 440);

    // A fresh snapshot is current; after two poll intervals it is stale.
    for (age, stale) in [(0, false), (600, true)] {
        sqlx::query("DELETE FROM quota_snapshots").execute(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO quota_snapshots (provider_id, session_used_pct, taken_at) \
             VALUES ($1::uuid, 37.5, now() - make_interval(secs => $2))",
        )
        .bind(&id)
        .bind(f64::from(age))
        .execute(&pool)
        .await
        .unwrap();
        let (_, all) = app.send("GET", "/api/v1/providers/stats", &[], "").await;
        assert_eq!(all[0]["quota"]["session_used_pct"], 37.5);
        assert_eq!(all[0]["quota"]["stale"], stale, "{all}");
    }
    // A poll that learns nothing keeps the last snapshot.
    app.core.poll_quotas().await;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM quota_snapshots").fetch_one(&pool).await.unwrap();
    assert_eq!(count, 1);
    pool.close().await;
    app.drop_database().await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_dashboard_counts_runs_and_is_empty_without_them() {
    use helios_core::testing::catalog::GOOD_KEY;
    use helios_core::testing::scripted::{simple_orchestrator, text};

    let model = simple_orchestrator(|_, _| text("hello"));
    let app = common::app_with(FakeCatalog::with_agent(), Some(model), &[]).await;
    for window in ["24h", "7d", "30d"] {
        let (status, empty) = app.send("GET", &format!("/api/v1/stats?window={window}"), &[], "").await;
        assert_eq!(status, StatusCode::OK, "{empty}");
        assert_eq!(
            (empty["requests"].as_i64(), empty["tokens"].as_i64(), empty["runs"].as_i64()),
            (Some(0), Some(0), Some(0))
        );
        assert_eq!(empty["plan_quality"]["repair_rate"], 0.0);
        assert_eq!(
            empty["series"].as_array().unwrap().len(),
            match window {
                "24h" => 24,
                "7d" => 7,
                _ => 30,
            }
        );
    }
    app.configure(&[("m", true)]).await;
    let body = json!({"model": "Research Assistant", "messages": [{"role": "user", "content": "hi"}]}).to_string();
    app.send("POST", "/v1/chat/completions", &[("x-access-key", GOOD_KEY)], &body).await;
    app.core.flush().await;

    let (_, stats) = app.send("GET", "/api/v1/stats", &[], "").await;
    assert_eq!(stats["window"], "7d");
    assert_eq!(stats["requests"], 1);
    assert_eq!(stats["runs"], 1);
    assert_eq!(stats["tokens"], 30);
    assert_eq!(stats["active_runs"], 0);
    assert_eq!(stats["runs_by_status"][0], json!({"name": "completed", "count": 1}));
    assert_eq!(stats["runs_by_complexity"][0]["name"], "SIMPLE");
    assert_eq!(stats["top_agents"][0]["name"], "Research Assistant");
    assert_eq!(stats["top_models"][0]["calls"], 2);
    assert_eq!(stats["plan_quality"]["planned"], 1);
    assert!(stats["first_token_p50_ms"].as_f64().is_some());
    assert_eq!(stats["series"].as_array().unwrap().last().unwrap()["requests"], 1);
    let (status, _) = app.send("GET", "/api/v1/stats?window=1y", &[], "").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    app.drop_database().await;
}
