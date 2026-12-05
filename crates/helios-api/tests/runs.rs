//! COMPLEX runs end to end with a scripted model.

mod common;

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use futures::StreamExt;
use helios_core::providers::{ChatCall, ProviderError, ProviderErrorKind, Purpose};
use helios_core::runs::control::RunAccess;
use helios_core::testing::catalog::{FakeCatalog, GOOD_KEY};
use helios_core::testing::scripted::{Script, ScriptedProvider, complex_plan, failure, text};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

/// Which worker a call is for (its system prompt starts with `TASK-n`).
fn worker_step(call: &ChatCall) -> u32 {
    call.messages[0].plain_text().strip_prefix("TASK-").and_then(|s| s.chars().next()?.to_digit(10)).unwrap_or(0)
}

fn model(plan: Value, worker: impl Fn(u32) -> Script + Send + Sync + 'static) -> Arc<ScriptedProvider> {
    ScriptedProvider::new(move |call, _| match call.purpose {
        Purpose::Plan => text(plan.to_string()),
        Purpose::Ack => text("On it."),
        Purpose::Worker => worker(worker_step(call)),
        Purpose::Synthesis => text("Here is the summary."),
        _ => text("?"),
    })
}

fn slow(seconds_ms: u64, answer: &str) -> Script {
    Script { delay: Duration::from_millis(seconds_ms), ..text(answer) }
}

async fn app(model: Arc<ScriptedProvider>, extra: &[(&str, &str)]) -> common::TestApp {
    let app = common::app_with(FakeCatalog::with_agent(), Some(model), extra).await;
    app.configure(&[("orchestrator", true), ("worker", true)]).await;
    app
}

fn body(extra: Value) -> String {
    let mut body = json!({"model": "Research Assistant", "messages": [{"role": "user", "content": "a complex task"}]});
    body.as_object_mut().unwrap().extend(extra.as_object().cloned().unwrap_or_default());
    body.to_string()
}

async fn post(app: &common::TestApp, extra: Value, headers: &[(&str, &str)]) -> (StatusCode, Value) {
    let mut all = vec![("x-access-key", GOOD_KEY)];
    all.extend_from_slice(headers);
    app.send("POST", "/v1/chat/completions", &all, &body(extra)).await
}

async fn trace(app: &common::TestApp, run_id: &str) -> Value {
    app.send("GET", &format!("/api/v1/traces/{run_id}"), &[], "").await.1
}

async fn wait_for_end(app: &common::TestApp, run_id: &str) -> Value {
    for _ in 0..300 {
        let detail = trace(app, run_id).await;
        if detail["active"] == false {
            return detail;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the run did not end");
}

fn statuses(detail: &Value) -> Vec<&str> {
    detail["agents"].as_array().unwrap().iter().map(|a| a["status"].as_str().unwrap()).collect()
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn fan_out_fan_in_with_ack_summary_and_usage_totals() {
    let plan = complex_plan(&[(1, &[], false), (2, &[], false), (3, &[1, 2], true)]);
    let model = model(plan, |step| slow(if step == 3 { 0 } else { 300 }, &format!("result of {step}")));
    let app = app(model.clone(), &[]).await;

    let started = std::time::Instant::now();
    let (status, completion) = post(&app, json!({"temperature": 0.7}), &[]).await;
    assert_eq!(status, StatusCode::OK, "{completion}");
    assert!(started.elapsed() < Duration::from_millis(1500), "1 and 2 ran in parallel");
    assert_eq!(completion["choices"][0]["message"]["content"], "On it.\n\nHere is the summary.");
    assert_eq!(completion["helios"]["complexity"], "COMPLEX");
    assert_eq!(completion["helios"]["status"], "completed");

    let calls = model.calls();
    let purposes: Vec<Purpose> = calls.iter().map(|c| c.purpose).collect();
    assert_eq!(purposes.first(), Some(&Purpose::Plan));
    assert_eq!(purposes.last(), Some(&Purpose::Synthesis));
    // The fan-in sees both inputs.
    let third = calls.iter().find(|c| c.purpose == Purpose::Worker && worker_step(c) == 3).unwrap();
    let input = third.messages[1].plain_text();
    assert!(input.contains("result of 1") && input.contains("result of 2"), "{input}");
    // Nothing about the request or the plan reaches a worker.
    for call in calls.iter().filter(|c| c.purpose == Purpose::Worker) {
        let seen: String = call.messages.iter().map(|m| m.plain_text()).collect();
        assert!(!seen.contains("a complex task") && !seen.contains("agent-"), "{seen}");
    }
    // Persona speaks the ack and the summary; workers do not carry it.
    for call in &calls {
        let persona = call.messages[0].plain_text().contains("meticulous");
        assert_eq!(persona, matches!(call.purpose, Purpose::Ack | Purpose::Synthesis), "{:?}", call.purpose);
    }
    // Client sampling applies to the user-facing synthesis only.
    for call in &calls {
        assert_eq!(call.sampling.temperature.is_some(), call.purpose == Purpose::Synthesis);
    }
    let synthesis = calls.last().unwrap().messages.last().unwrap().plain_text();
    assert!(synthesis.contains("\"incomplete\":false") && synthesis.contains("result of 3"), "{synthesis}");

    // Usage is the sum over all six calls.
    assert_eq!(completion["usage"]["prompt_tokens"], 60);
    assert_eq!(completion["helios"]["usage_breakdown"]["workers"]["prompt_tokens"], 30);

    let run_id = completion["helios"]["run_id"].as_str().unwrap();
    let detail = trace(&app, run_id).await;
    assert_eq!(statuses(&detail), ["succeeded", "succeeded", "succeeded"]);
    assert_eq!(detail["run"]["aggregate"]["results"][2]["output"], "result of 3");
    assert_eq!(detail["agents"][2]["wait_for_agent"], json!([1, 2]));
    assert_eq!(detail["llm_calls"].as_array().unwrap().len(), 6);
    let states = detail["events"].as_array().unwrap().iter().filter(|e| e["kind"] == "agent.state").count();
    assert_eq!(states, 6);

    // The chat stores exactly what the client saw.
    let chat_id = completion["helios"]["chat_id"].as_str().unwrap();
    let (_, chat) = app.send("GET", &format!("/api/v1/chats/{chat_id}"), &[], "").await;
    assert_eq!(chat["messages"][1]["content"], "On it.\n\nHere is the summary.");
    app.drop_database().await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn failures_skip_dependants_and_timeouts_still_synthesise() {
    let plan = complex_plan(&[(1, &[], false), (2, &[1], true), (3, &[], false)]);
    let model = model(plan, |step| match step {
        1 => failure(ProviderError::new(ProviderErrorKind::Server, "worker exploded")),
        _ => text("fine"),
    });
    let app = app(model.clone(), &[]).await;
    let (status, completion) = post(&app, json!({}), &[]).await;
    assert_eq!(status, StatusCode::OK, "{completion}");
    assert_eq!(completion["helios"]["status"], "completed_with_errors");
    let detail = trace(&app, completion["helios"]["run_id"].as_str().unwrap()).await;
    assert_eq!(statuses(&detail), ["failed", "skipped", "succeeded"]);
    assert!(detail["agents"][0]["error"].as_str().unwrap().contains("worker exploded"));
    assert_eq!(detail["agents"][1]["error"], "dependency_failed:1");
    let synthesis = model.calls().last().unwrap().messages.last().unwrap().plain_text();
    assert!(synthesis.contains("\"incomplete\":true") && synthesis.contains("worker exploded"));
    app.drop_database().await;

    // The run deadline cuts workers off; the summary is still written.
    let plan = complex_plan(&[(1, &[], true)]);
    let model = self::model(plan, |_| Script { hang: true, ..text("") });
    let app = self::app(model, &[("HELIOS_RUN_TIMEOUT_SECS", "1")]).await;
    let (status, completion) = post(&app, json!({}), &[]).await;
    assert_eq!(status, StatusCode::OK, "{completion}");
    assert_eq!(completion["helios"]["status"], "completed_with_errors");
    let detail = trace(&app, completion["helios"]["run_id"].as_str().unwrap()).await;
    assert_eq!(statuses(&detail), ["cancelled"]);
    assert_eq!(detail["agents"][0]["error"], "run_timeout");
    app.drop_database().await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn async_and_sync_timeout_return_running_and_the_run_continues() {
    for (headers, extra) in [(vec![("x-helios-wait", "async")], vec![]), (vec![], vec![("HELIOS_SYNC_WAIT_SECS", "0")])]
    {
        let model = model(complex_plan(&[(1, &[], true)]), |_| slow(600, "late result"));
        let app = app(model, &extra).await;
        let started = std::time::Instant::now();
        let (status, completion) = post(&app, json!({}), &headers).await;
        assert_eq!(status, StatusCode::OK, "{completion}");
        assert!(started.elapsed() < Duration::from_millis(500));
        assert_eq!(completion["helios"]["status"], "running");
        let content = completion["choices"][0]["message"]["content"].as_str().unwrap();
        assert!(content.starts_with("On it."), "{content}");
        assert!(!content.contains("summary"));
        let detail = wait_for_end(&app, completion["helios"]["run_id"].as_str().unwrap()).await;
        assert_eq!(detail["run"]["status"], "completed");
        assert_eq!(detail["run"]["final_text"], "On it.\n\nHere is the summary.");
        app.drop_database().await;
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_dropped_stream_does_not_stop_the_run_and_cancel_does() {
    let model = model(complex_plan(&[(1, &[], true)]), |_| slow(400, "done anyway"));
    let app = app(model.clone(), &[]).await;
    let request = Request::post("/v1/chat/completions")
        .header("x-access-key", GOOD_KEY)
        .header("content-type", "application/json")
        .body(Body::from(body(json!({"stream": true}))))
        .unwrap();
    let response = app.router.clone().oneshot(request).await.unwrap();
    let run_id = response.headers()["x-helios-run-id"].to_str().unwrap().to_string();
    let mut stream = response.into_body().into_data_stream();
    let mut seen = String::new();
    while !seen.contains("On it.") {
        seen.push_str(&String::from_utf8_lossy(&stream.next().await.unwrap().unwrap()));
    }
    drop(stream); // the client goes away
    let detail = wait_for_end(&app, &run_id).await;
    assert_eq!(detail["run"]["status"], "completed");
    app.drop_database().await;

    // Cancel mid-run: workers stop, no synthesis.
    let model = self::model(complex_plan(&[(1, &[], false), (2, &[1], true)]), |_| Script { hang: true, ..text("") });
    let app = self::app(model.clone(), &[]).await;
    let (_, completion) = post(&app, json!({}), &[("x-helios-wait", "async")]).await;
    let run_id = Uuid::parse_str(completion["helios"]["run_id"].as_str().unwrap()).unwrap();
    for _ in 0..200 {
        if model.calls().iter().any(|c| c.purpose == Purpose::Worker) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let snapshot = app.core.run_snapshot(run_id, &RunAccess::Admin).await.unwrap();
    assert_eq!(snapshot.agents[0].status, "running");
    assert_eq!(snapshot.agents[1].status, "pending");
    let stranger = RunAccess::Caller("someone".into());
    assert!(app.core.cancel_run(run_id, &stranger).await.is_err());
    app.core.cancel_run(run_id, &RunAccess::Admin).await.unwrap();
    let detail = wait_for_end(&app, &run_id.to_string()).await;
    assert_eq!(detail["run"]["status"], "cancelled");
    assert_eq!(statuses(&detail), ["cancelled", "cancelled"]);
    assert!(model.calls().iter().all(|c| c.purpose != Purpose::Synthesis));
    assert!(detail["run"]["final_text"].as_str().unwrap().contains("Stopped"));
    assert!(detail["events"].to_string().contains("run.cancelled"));
    assert!(app.core.cancel_run(run_id, &RunAccess::Admin).await.is_err(), "already finished");
    app.drop_database().await;
}
