//! Every request leaves a trace; secrets and content policy are honoured.

mod common;

use axum::http::StatusCode;
use helios_core::testing::catalog::{FakeCatalog, GOOD_KEY};
use helios_core::testing::scripted::{simple_orchestrator, text};
use serde_json::{Value, json};

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn requests_are_traced_filtered_and_redacted() {
    // The model echoes secrets: they must not survive into the trace.
    let model = simple_orchestrator(|_, _| text(format!("key is {GOOD_KEY}-abc and hf_provider_secret_value")));
    let app = common::app_with(FakeCatalog::with_agent(), Some(model), &[]).await;
    app.configure(&[("orchestrator", true)]).await;

    let key = format!("{GOOD_KEY}-abc");
    let mut run_ids = Vec::new();
    for (project, question) in [("acme", "alpha 100% question"), ("beta", "second question")] {
        let body = json!({"model": "Research Assistant", "user": "u-1",
            "messages": [{"role": "user", "content": question}]});
        let (status, completion) = app
            .send(
                "POST",
                "/v1/chat/completions",
                &[("x-access-key", &key), ("x-helios-project", project)],
                &body.to_string(),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{completion}");
        run_ids.push(completion["helios"]["run_id"].as_str().unwrap().to_string());
    }

    // The memory upload adds its own event after a run ends.
    app.memory_settled().await;
    let (status, page) = app.send("GET", "/api/v1/traces?limit=1", &[], "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["items"][0]["run_id"], run_ids[1].as_str(), "newest first");
    let cursor = page["next_cursor"].as_str().unwrap();
    let (_, next) = app.send("GET", &format!("/api/v1/traces?limit=1&cursor={cursor}"), &[], "").await;
    assert_eq!(next["items"][0]["run_id"], run_ids[0].as_str());
    assert_eq!(next["next_cursor"], Value::Null);

    // The list searches conversation names.
    let (_, first) = app.send("GET", &format!("/api/v1/traces/{}", run_ids[0]), &[], "").await;
    let path = format!("/v1/conversations/{}", first["run"]["chat_id"].as_str().unwrap());
    let rename = json!({ "name": "alpha 100% question" }).to_string();
    let (status, renamed) = app.send("PATCH", &path, &[("x-access-key", &key)], &rename).await;
    assert_eq!(status, StatusCode::OK, "{renamed}");

    let count = |v: &Value| v["items"].as_array().unwrap().len();
    for (query, expected) in [
        ("project=ACME", 1),
        ("status=completed", 2),
        ("status=failed", 0),
        ("agent=research%20assistant", 2),
        ("q=100%25", 1),
        ("q=_", 0),
        ("user_fp=nobody", 0),
    ] {
        let (_, found) = app.send("GET", &format!("/api/v1/traces?{query}"), &[], "").await;
        assert_eq!(count(&found), expected, "{query}: {found}");
    }

    let (_, detail) = app.send("GET", &format!("/api/v1/traces/{}", run_ids[0]), &[], "").await;
    let kinds: Vec<&str> = detail["events"].as_array().unwrap().iter().map(|e| e["kind"].as_str().unwrap()).collect();
    for expected in [
        "request.received",
        "gravity.agent_loaded",
        "project.resolved",
        "chat.resolved",
        "llm.request",
        "llm.response",
        "run.finished",
    ] {
        assert!(kinds.contains(&expected), "missing {expected} in {kinds:?}");
    }
    let events = detail["events"].to_string();
    assert!(!events.contains(&key), "access key in trace");
    assert!(!events.contains("hf_provider_secret_value"), "provider credential in trace");
    assert!(events.contains("«redacted»"));
    assert_eq!(detail["llm_calls"][0]["purpose"], "plan");
    assert_eq!(detail["llm_calls"][1]["purpose"], "worker");
    assert_eq!(detail["run"]["plan"]["complexity"], "SIMPLE");
    assert_eq!(detail["agents"][0]["status"], "succeeded");
    assert!(kinds.contains(&"decision.plan_accepted") && kinds.contains(&"decision.model_selected"));
    assert!(kinds.contains(&"protocol.loaded"));
    assert_eq!(detail["run"]["prompt_tokens"], 20);
    assert_eq!(detail["active"], false);

    let last = detail["events"].as_array().unwrap().last().unwrap()["id"].as_i64().unwrap();
    let (_, newer) = app.send("GET", &format!("/api/v1/traces/{}/events?after={last}", run_ids[0]), &[], "").await;
    assert_eq!(newer["events"], json!([]));

    let chat_id = detail["run"]["chat_id"].as_str().unwrap();
    let (_, chat) = app.send("GET", &format!("/api/v1/chats/{chat_id}"), &[], "").await;
    assert_eq!(chat["messages"].as_array().unwrap().len(), 2);
    assert_eq!(chat["runs"].as_array().unwrap().len(), 1);
    app.drop_database().await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn content_policy_none_stores_only_lengths_and_hashes() {
    let model = simple_orchestrator(|_, _| text("a private answer"));
    let app = common::app_with(FakeCatalog::with_agent(), Some(model), &[("HELIOS_TRACE_CONTENT", "none")]).await;
    app.configure(&[("orchestrator", true)]).await;
    let body = json!({"model": "Research Assistant", "messages": [{"role": "user", "content": "a private question"}]});
    let (_, completion) =
        app.send("POST", "/v1/chat/completions", &[("x-access-key", GOOD_KEY)], &body.to_string()).await;
    let run_id = completion["helios"]["run_id"].as_str().unwrap();
    let (_, detail) = app.send("GET", &format!("/api/v1/traces/{run_id}"), &[], "").await;
    let events = detail["events"].to_string();
    assert!(!events.contains("a private answer") && !events.contains("a private question"), "{events}");
    assert!(events.contains("sha256"));
    app.drop_database().await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn purge_removes_logs_but_keeps_conversations() {
    let model = simple_orchestrator(|_, _| text("an answer"));
    let app = common::app_with(FakeCatalog::with_agent(), Some(model), &[]).await;
    app.configure(&[("orchestrator", true)]).await;
    let body = json!({"model": "Research Assistant", "messages": [{"role": "user", "content": "a question"}]});
    let (_, completion) =
        app.send("POST", "/v1/chat/completions", &[("x-access-key", GOOD_KEY)], &body.to_string()).await;
    let run_id = completion["helios"]["run_id"].as_str().unwrap();
    app.memory_settled().await;
    let (_, detail) = app.send("GET", &format!("/api/v1/traces/{run_id}"), &[], "").await;
    let chat_id = detail["run"]["chat_id"].as_str().unwrap();

    let (status, report) = app.send("DELETE", "/api/v1/traces", &[], "").await;
    assert_eq!(status, StatusCode::OK, "{report}");
    assert_eq!(report["runs_deleted"], 1);
    assert_eq!(report["runs_kept"], 0);
    assert!(report["events_deleted"].as_u64().unwrap() > 0);

    let (_, page) = app.send("GET", "/api/v1/traces", &[], "").await;
    assert_eq!(page["items"], json!([]));
    let pool = app.pool().await;
    let left: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM trace_events) + (SELECT count(*) FROM llm_calls) + \
         (SELECT count(*) FROM tool_calls) + (SELECT count(*) FROM run_agents)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(left, 0);
    let (_, chat) = app.send("GET", &format!("/api/v1/chats/{chat_id}"), &[], "").await;
    assert_eq!(chat["messages"].as_array().unwrap().len(), 2);

    // The next upload must not rewrite the purged turn with what is left to know about it (made
    // visible here by renaming the chat's Agent, the fallback speaker).
    sqlx::query("UPDATE chats SET agent_name = 'Someone Else'").execute(&pool).await.unwrap();
    pool.close().await;
    let before = app.memory.dialogs();
    let body = json!({"model": "Research Assistant", "messages": [
        {"role": "user", "content": "a question"},
        {"role": "assistant", "content": "an answer"},
        {"role": "user", "content": "another question"}]});
    let (status, completion) =
        app.send("POST", "/v1/chat/completions", &[("x-access-key", GOOD_KEY)], &body.to_string()).await;
    assert_eq!(status, StatusCode::OK, "{completion}");
    app.memory_settled().await;
    let first = before.iter().find(|d| d.dialog_id == format!("{chat_id}/0")).expect("first turn");
    let after = app.memory.dialogs();
    let kept = after.iter().find(|d| d.dialog_id == first.dialog_id).expect("still stored");
    assert_eq!(format!("{kept:?}"), format!("{first:?}"));
    assert!(after.len() > before.len(), "the new turn is uploaded");
    app.drop_database().await;
}
