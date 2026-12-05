//! OpenAI client-side tools round-trip (docs/CHAT_API.md §7).

mod common;

use axum::http::StatusCode;
use helios_core::providers::{Purpose, Role, ToolCallRequest};
use helios_core::testing::catalog::{FakeCatalog, GOOD_KEY};
use helios_core::testing::scripted::{Script, ScriptedProvider, complex_plan, simple_plan, text};
use serde_json::{Value, json};

fn two_calls() -> Script {
    Script {
        tool_calls: vec![
            ToolCallRequest::new("call_a", "get_weather", r#"{"city":"Bern"}"#),
            ToolCallRequest::new("call_b", "get_weather", r#"{"city":"Basel"}"#),
        ],
        ..text("")
    }
}

/// Asks for the weather first; with results it answers from them.
fn model(plan: Value) -> std::sync::Arc<ScriptedProvider> {
    ScriptedProvider::new(move |call, _| {
        let results: Vec<String> =
            call.messages.iter().filter(|m| m.role == Role::Tool).map(|m| m.plain_text()).collect();
        let offered = call.tools.iter().any(|t| t.name == "get_weather");
        match call.purpose {
            Purpose::Plan => text(plan.to_string()),
            Purpose::Ack => text("Looking."),
            _ if !results.is_empty() => text(format!("Weather: {}", results.join(", "))),
            _ if offered => two_calls(),
            _ => text("no tools offered"),
        }
    })
}

fn tools() -> Value {
    json!([{"type": "function", "function": {"name": "get_weather", "description": "Weather of a city",
        "parameters": {"type": "object", "properties": {"city": {"type": "string"}}}}}])
}

fn request(messages: &Value, stream: bool) -> String {
    json!({"model": "Research Assistant", "messages": messages, "tools": tools(), "stream": stream}).to_string()
}

async fn send(app: &common::TestApp, messages: &Value, stream: bool) -> (StatusCode, axum::http::HeaderMap, String) {
    app.raw("POST", "/v1/chat/completions", &[("x-access-key", GOOD_KEY)], &request(messages, stream)).await
}

fn follow_up(assistant: Value, results: &[(&str, &str)]) -> Value {
    let mut messages = vec![json!({"role": "user", "content": "weather?"}), assistant];
    for (id, content) in results {
        messages.push(json!({"role": "tool", "tool_call_id": id, "content": content}));
    }
    Value::Array(messages)
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn tool_calls_suspend_the_run_and_results_resume_it() {
    let model = model(simple_plan());
    let app = common::app_with(FakeCatalog::with_agent(), Some(model.clone()), &[]).await;
    app.configure(&[("orchestrator", true)]).await;

    let (status, headers, raw) = send(&app, &json!([{"role": "user", "content": "weather?"}]), false).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let first: Value = serde_json::from_str(&raw).unwrap();
    // OpenAI's shape.
    assert_eq!(first["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(
        first["choices"][0]["message"],
        json!({"role": "assistant", "content": null, "tool_calls": [
            {"id": "call_a", "type": "function", "function": {"name": "get_weather", "arguments": "{\"city\":\"Bern\"}"}},
            {"id": "call_b", "type": "function", "function": {"name": "get_weather", "arguments": "{\"city\":\"Basel\"}"}}
        ]})
    );
    assert_eq!(first["helios"]["status"], "awaiting_client_tool");
    // The planner knew about the client's tool.
    assert!(model.calls()[0].messages[0].plain_text().contains("get_weather — Weather of a city"));
    let run_id = headers["x-helios-run-id"].to_str().unwrap().to_string();
    let assistant = first["choices"][0]["message"].clone();

    // Results for the wrong calls, or only some of them, conflict.
    for wrong in [vec![("call_a", "sunny")], vec![("call_a", "sunny"), ("call_x", "rain")]] {
        let (status, _, raw) = send(&app, &follow_up(assistant.clone(), &wrong), false).await;
        assert_eq!(status, StatusCode::CONFLICT, "{raw}");
        assert!(raw.contains("run_conflict"));
    }

    let results = [("call_b", "rain"), ("call_a", "sunny")];
    let (status, headers, raw) = send(&app, &follow_up(assistant.clone(), &results), false).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let second: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(headers["x-helios-run-id"], run_id.as_str(), "the same run goes on");
    assert_eq!(second["choices"][0]["finish_reason"], "stop");
    assert_eq!(second["choices"][0]["message"]["content"], "Weather: rain, sunny");
    assert_eq!(second["helios"]["status"], "completed");
    // Usage spans both halves: plan + tool turn + answer.
    assert_eq!(second["usage"]["prompt_tokens"], 30);
    assert_eq!(model.calls().len(), 3, "resuming does not plan again");

    // The same results a second time: nothing is waiting any more.
    let (status, _, _) = send(&app, &follow_up(assistant, &results), false).await;
    assert_eq!(status, StatusCode::CONFLICT);

    let (_, detail) = app.send("GET", &format!("/api/v1/traces/{run_id}"), &[], "").await;
    assert_eq!(detail["agents"][0]["status"], "succeeded");
    let events = detail["events"].to_string();
    assert!(events.contains("client_tool.requested") && events.contains("client_tool.resumed"));
    app.drop_database().await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn streamed_tool_calls_complex_synthesis_and_abandoned_calls() {
    let model = model(complex_plan(&[(1, &[], true)]));
    let app = common::app_with(FakeCatalog::with_agent(), Some(model.clone()), &[]).await;
    app.configure(&[("orchestrator", true)]).await;

    let (status, headers, raw) = send(&app, &json!([{"role": "user", "content": "weather?"}]), true).await;
    assert_eq!(status, StatusCode::OK);
    let chunks: Vec<Value> = raw
        .lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .filter(|d| *d != "[DONE]")
        .map(|d| serde_json::from_str(d).unwrap())
        .collect();
    let calls = chunks.iter().find(|c| c["choices"][0]["delta"]["tool_calls"].is_array()).expect("tool chunk");
    assert_eq!(calls["choices"][0]["delta"]["tool_calls"][1]["index"], 1);
    assert_eq!(calls["choices"][0]["delta"]["tool_calls"][1]["id"], "call_b");
    assert_eq!(chunks.last().unwrap()["choices"][0]["finish_reason"], "tool_calls");
    // Workers do not get the client's tools; only the synthesis does.
    for call in model.calls() {
        let offered = call.tools.iter().any(|t| t.name == "get_weather");
        assert_eq!(offered, call.purpose == Purpose::Synthesis, "{:?}", call.purpose);
    }
    let run_id = headers["x-helios-run-id"].to_str().unwrap().to_string();
    let assistant =
        json!({"role": "assistant", "content": "Looking.", "tool_calls": calls["choices"][0]["delta"]["tool_calls"]});
    let (status, _, raw) = send(&app, &follow_up(assistant, &[("call_a", "sunny"), ("call_b", "rain")]), true).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains("Weather: sunny, rain"), "{raw}");
    let (_, detail) = app.send("GET", &format!("/api/v1/traces/{run_id}"), &[], "").await;
    assert_eq!(detail["run"]["status"], "completed");

    // A new message instead of results abandons the waiting run.
    let (_, headers, _) = send(&app, &json!([{"role": "user", "content": "another chat"}]), false).await;
    let abandoned = headers["x-helios-run-id"].to_str().unwrap().to_string();
    let moved_on = json!([{"role": "user", "content": "another chat"}, {"role": "user", "content": "never mind"}]);
    let (status, _, _) = send(&app, &moved_on, false).await;
    assert_eq!(status, StatusCode::OK);
    let (_, detail) = app.send("GET", &format!("/api/v1/traces/{abandoned}"), &[], "").await;
    assert_eq!(detail["run"]["status"], "cancelled");
    assert_eq!(detail["run"]["error_code"], "abandoned");
    app.drop_database().await;
}
