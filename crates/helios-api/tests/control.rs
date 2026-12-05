//! Status and stop from inside the chat, the run endpoints and late delivery.

mod common;

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use helios_core::providers::{ChatCall, Purpose, Role};
use helios_core::testing::catalog::{FakeCatalog, GOOD_KEY};
use helios_core::testing::scripted::{Script, ScriptedProvider, complex_plan, text, tool_call};
use serde_json::{Value, json};

const ADMIN: (&str, &str) = ("authorization", "Bearer admin-secret");

fn last_user(call: &ChatCall) -> String {
    call.messages.iter().rev().find(|m| m.role == Role::User).map(|m| m.plain_text()).unwrap_or_default()
}

/// Plans COMPLEX with one worker taking `worker`; control turns use the tool the message calls for.
fn model(worker: Script) -> Arc<ScriptedProvider> {
    ScriptedProvider::new(move |call, _| match call.purpose {
        Purpose::Plan => text(complex_plan(&[(1, &[], true)]).to_string()),
        Purpose::Ack => text("On it."),
        Purpose::Worker => worker.clone(),
        Purpose::Synthesis => text("Final summary."),
        Purpose::Control => {
            let asked = last_user(call);
            let results: Vec<String> =
                call.messages.iter().filter(|m| m.role == Role::Tool).map(|m| m.plain_text()).collect();
            match results.last() {
                Some(r) => text(format!("Tool said: {r}")),
                None if asked.contains("how far") => tool_call("helios_run_status", json!({})),
                None if asked.contains("stop") => tool_call("helios_cancel_run", json!({"confirm_phrase": asked})),
                // A confused model that tries to cancel without being asked.
                None if asked.contains("weather") => tool_call("helios_cancel_run", json!({"confirm_phrase": asked})),
                None => text("Sure. By the way, I am still working on your task."),
            }
        }
        _ => text("?"),
    })
}

async fn app(model: Arc<ScriptedProvider>) -> common::TestApp {
    let app = common::app_with(FakeCatalog::with_agent(), Some(model), &[("HELIOS_ADMIN_TOKEN", "admin-secret")]).await;
    app.configure(&[("orchestrator", true)]).await;
    app
}

async fn say(app: &common::TestApp, chat: Option<&str>, content: &str, wait: &str) -> Value {
    let body = json!({"model": "Research Assistant", "messages": [{"role": "user", "content": content}]});
    let mut headers = vec![("x-access-key", GOOD_KEY), ("x-helios-wait", wait)];
    if let Some(chat) = chat {
        headers.push(("x-helios-chat-id", chat));
    }
    let (status, completion) = app.send("POST", "/v1/chat/completions", &headers, &body.to_string()).await;
    assert_eq!(status, StatusCode::OK, "{completion}");
    completion
}

fn content(completion: &Value) -> &str {
    completion["choices"][0]["message"]["content"].as_str().unwrap()
}

async fn run_status(app: &common::TestApp, run: &str) -> String {
    let (_, snapshot) = app.send("GET", &format!("/api/v1/runs/{run}"), &[ADMIN], "").await;
    snapshot["status"].as_str().unwrap_or_default().to_string()
}

async fn wait_for(app: &common::TestApp, run: &str, status: &str) {
    for _ in 0..300 {
        if run_status(app, run).await == status {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("run never became {status}: {}", run_status(app, run).await);
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn status_other_refused_cancel_and_stop() {
    let model = model(Script { hang: true, ..text("") });
    let app = app(model.clone()).await;
    let first = say(&app, None, "do the big thing", "async").await;
    let chat = first["helios"]["chat_id"].as_str().unwrap();
    let run = first["helios"]["run_id"].as_str().unwrap();

    let status = say(&app, Some(chat), "how far are you?", "sync").await;
    assert!(content(&status).contains("agent-1") && content(&status).contains("running"), "{status}");
    let control = model.calls().into_iter().find(|c| c.purpose == Purpose::Control).unwrap();
    assert!(control.messages[0].plain_text().contains("meticulous"), "answers in persona");
    assert_eq!(control.tools.len(), 2);

    let other = say(&app, Some(chat), "what is 2+2", "sync").await;
    assert!(content(&other).contains("still working"));
    let refused = say(&app, Some(chat), "what is the weather", "sync").await;
    assert!(content(&refused).contains("refused"), "{refused}");
    assert_ne!(run_status(&app, run).await, "cancelled");

    // The run's own caller may look and stop; a stranger sees nothing.
    let path = format!("/api/v1/runs/{run}");
    let (code, _) = app.send("GET", &path, &[("x-access-key", GOOD_KEY)], "").await;
    assert_eq!(code, StatusCode::OK);
    let (code, _) = app.send("GET", &path, &[("x-access-key", "good-key-else")], "").await;
    assert_eq!(code, StatusCode::NOT_FOUND);
    let (code, _) = app.send("POST", &format!("{path}/cancel"), &[], "").await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);

    let stopped = say(&app, Some(chat), "please stop", "sync").await;
    assert!(content(&stopped).contains("cancelled"), "{stopped}");
    wait_for(&app, run, "cancelled").await;
    let (code, _) = app.send("POST", &format!("{path}/cancel"), &[ADMIN], "").await;
    assert_eq!(code, StatusCode::CONFLICT);

    let (_, page) = app.send("GET", "/api/v1/traces", &[ADMIN], "").await;
    let latest = page["items"][0]["run_id"].as_str().unwrap();
    let (_, detail) = app.send("GET", &format!("/api/v1/traces/{latest}"), &[ADMIN], "").await;
    let intent = detail["events"].as_array().unwrap().iter().find(|e| e["kind"] == "control.intent").unwrap();
    assert_eq!(intent["payload"]["intent"], "stop");
    app.drop_database().await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_result_nobody_received_is_prefixed_exactly_once() {
    let model = model(Script { delay: Duration::from_millis(300), ..text("worker output") });
    let app = app(model).await;
    let first = say(&app, None, "do the big thing", "async").await;
    let chat = first["helios"]["chat_id"].as_str().unwrap();
    wait_for(&app, first["helios"]["run_id"].as_str().unwrap(), "completed").await;

    // This new message is planned as a task of its own and carries the late result first.
    let next = say(&app, Some(chat), "and now?", "sync").await;
    assert!(content(&next).starts_with("Here is the result of your earlier request:"), "{next}");
    assert!(content(&next).contains("Final summary."));

    let again = say(&app, Some(chat), "one more", "sync").await;
    assert!(!content(&again).contains("earlier request"), "{again}");

    // The late answer of the first run is still part of the stored chat.
    let (_, detail) = app.send("GET", &format!("/api/v1/chats/{chat}"), &[ADMIN], "").await;
    let answers: Vec<&str> = detail["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "assistant")
        .map(|m| m["content"].as_str().unwrap())
        .collect();
    assert_eq!(answers[0], "On it.\n\nFinal summary.");
    app.drop_database().await;
}
