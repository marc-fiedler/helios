//! `/v1/chat/completions` end to end (without planning: HTTP → core → scripted model).

mod common;

use axum::http::StatusCode;
use helios_core::testing::catalog::{FakeCatalog, GOOD_KEY};
use helios_core::testing::scripted::{ScriptedProvider, simple_orchestrator, text};
use serde_json::{Value, json};

const KEY: (&str, &str) = ("x-access-key", GOOD_KEY);

fn body(content: &str, extra: Value) -> String {
    let mut body = json!({"model": "Research Assistant", "messages": [{"role": "user", "content": content}]});
    body.as_object_mut().unwrap().extend(extra.as_object().cloned().unwrap_or_default());
    body.to_string()
}

fn sse_data(body: &str) -> Vec<String> {
    body.lines().filter_map(|l| l.strip_prefix("data: ")).map(str::to_string).collect()
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn unconfigured_helios_answers_503() {
    let app = common::app(FakeCatalog::with_agent(), &[]).await;
    let (status, error) = app.send("POST", "/v1/chat/completions", &[KEY], &body("hi", json!({}))).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(error["error"]["code"], "not_configured");
    app.drop_database().await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn persona_chat_streams_and_stores_only_new_turns() {
    let model = simple_orchestrator(|_, i| text(format!("answer {i}")));
    let app = common::app_with(FakeCatalog::with_agent(), Some(model.clone()), &[]).await;
    app.configure(&[("orchestrator", true)]).await;
    let pool = app.pool().await;

    // Non-streaming (each turn is planned, then answered).
    let request = body(
        "first question",
        json!({"temperature": 0.1, "messages": [
            {"role": "system", "content": "Be brief."},
            {"role": "user", "content": "first question"}]}),
    );
    let (status, headers, raw) =
        app.raw("POST", "/v1/chat/completions", &[KEY, ("x-helios-project", "Acme")], &request).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let completion: Value = serde_json::from_str(&raw).unwrap();
    let chat_id = headers["x-helios-chat-id"].to_str().unwrap().to_string();
    assert_eq!(headers["x-helios-project"], "Acme");
    assert!(completion["id"].as_str().unwrap().ends_with(headers["x-helios-run-id"].to_str().unwrap()));
    assert_eq!(completion["object"], "chat.completion");
    assert_eq!(completion["model"], "Research Assistant");
    assert_eq!(completion["choices"][0]["message"]["content"], "answer 0");
    assert_eq!(completion["choices"][0]["finish_reason"], "stop");
    // Usage is the sum over all calls of the run.
    assert_eq!(completion["usage"], json!({"prompt_tokens": 20, "completion_tokens": 10, "total_tokens": 30}));
    assert_eq!(completion["helios"]["complexity"], "SIMPLE");
    assert_eq!(completion["helios"]["usage_breakdown"]["plan"]["prompt_tokens"], 10);
    assert_eq!(completion["helios"]["chat_id"], chat_id.as_str());
    assert_eq!(completion["helios"]["status"], "completed");

    let call = &model.calls()[1];
    assert_eq!(call.model, "orchestrator");
    let system = call.messages[0].plain_text();
    assert!(system.starts_with("You are a meticulous research assistant."), "{system}");
    assert!(system.contains("Client instructions\nBe brief."));
    assert_eq!(call.sampling.temperature, Some(0.1));

    // The client resends the history; the stream continues the same chat.
    let request = json!({"model": "research assistant", "stream": true, "stream_options": {"include_usage": true},
        "messages": [
            {"role": "user", "content": "first question"},
            {"role": "assistant", "content": "answer 0"},
            {"role": "user", "content": "second question"}]})
    .to_string();
    let (status, headers, raw) =
        app.raw("POST", "/v1/chat/completions", &[KEY, ("x-helios-project", "acme")], &request).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["x-helios-chat-id"].to_str().unwrap(), chat_id, "case-insensitive project, same chat");
    assert_eq!(headers["x-helios-project"], "Acme", "the first spelling is kept");
    assert!(headers["content-type"].to_str().unwrap().starts_with("text/event-stream"));
    let data = sse_data(&raw);
    assert_eq!(data.last().unwrap(), "[DONE]");
    let chunks: Vec<Value> = data[..data.len() - 1].iter().map(|d| serde_json::from_str(d).unwrap()).collect();
    assert_eq!(chunks[0]["choices"][0]["delta"]["role"], "assistant");
    assert!(chunks.iter().all(|c| c["object"] == "chat.completion.chunk"));
    let content: String = chunks.iter().filter_map(|c| c["choices"][0]["delta"]["content"].as_str()).collect();
    assert_eq!(content, "answer 1");
    assert_eq!(chunks[chunks.len() - 2]["choices"][0]["finish_reason"], "stop");
    assert_eq!(chunks.last().unwrap()["usage"]["total_tokens"], 30);

    let roles: Vec<String> =
        sqlx::query_scalar("SELECT role FROM messages ORDER BY seq").fetch_all(&pool).await.unwrap();
    assert_eq!(roles, ["user", "assistant", "user", "assistant"]);
    let statuses: Vec<String> = sqlx::query_scalar("SELECT status FROM runs").fetch_all(&pool).await.unwrap();
    assert_eq!(statuses, ["completed", "completed"]);
    let calls: i64 =
        sqlx::query_scalar("SELECT count(*) FROM llm_calls WHERE status = 'ok'").fetch_one(&pool).await.unwrap();
    assert_eq!(calls, 4);

    // Another caller cannot continue this chat.
    let (status, error) = app
        .send(
            "POST",
            "/v1/chat/completions",
            &[("x-access-key", "good-key-2"), ("x-helios-project", "Acme"), ("x-helios-chat-id", &chat_id)],
            &body("hi", json!({})),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(error["error"]["code"], "chat_not_found");

    let long = "x".repeat(101);
    let (status, error) =
        app.send("POST", "/v1/chat/completions", &[KEY, ("x-helios-project", &long)], &body("hi", json!({}))).await;
    assert_eq!((status, error["error"]["code"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_project")));
    let (status, error) = app.send("POST", "/v1/chat/completions", &[KEY], &body("hi", json!({"n": 3}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error["error"]["code"], "unsupported_parameter");
    assert_eq!(error["error"]["param"], "n");
    let (status, error) = app.send("POST", "/v1/chat/completions", &[KEY], "{not json").await;
    assert_eq!((status, error["error"]["type"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_request_error")));

    pool.close().await;
    app.drop_database().await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn provider_failures_become_openai_errors_in_both_forms() {
    use helios_core::providers::{ProviderError, ProviderErrorKind};
    use helios_core::testing::scripted::failure;

    let model = ScriptedProvider::new(|_, _| failure(ProviderError::new(ProviderErrorKind::Server, "boom")));
    let app = common::app_with(FakeCatalog::with_agent(), Some(model), &[]).await;
    app.configure(&[("orchestrator", true)]).await;

    let (status, error) = app.send("POST", "/v1/chat/completions", &[KEY], &body("hi", json!({}))).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(error["error"]["code"], "upstream_error");

    let (status, _, raw) = app.raw("POST", "/v1/chat/completions", &[KEY], &body("hi", json!({"stream": true}))).await;
    assert_eq!(status, StatusCode::OK);
    let data = sse_data(&raw);
    assert_eq!(data.last().unwrap(), "[DONE]");
    let error: Value = serde_json::from_str(&data[data.len() - 2]).unwrap();
    assert_eq!(error["error"]["code"], "upstream_error");
    app.drop_database().await;
}
