//! Chats reach Singularity and come back as context; Singularity being down never fails a chat.

mod common;

use std::sync::atomic::Ordering;

use axum::http::StatusCode;
use helios_core::testing::catalog::{FakeCatalog, GOOD_KEY};
use helios_core::testing::scripted::{simple_orchestrator, text};
use serde_json::{Value, json};

async fn ask(app: &common::TestApp, key: &str, content: &str) -> Value {
    let body = json!({"model": "Research Assistant", "messages": [{"role": "user", "content": content}]});
    let (status, completion) = app
        .send("POST", "/v1/chat/completions", &[("x-access-key", key), ("x-helios-project", "acme")], &body.to_string())
        .await;
    assert_eq!(status, StatusCode::OK, "{completion}");
    completion
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn transcripts_are_stored_and_recalled_per_user() {
    let model = simple_orchestrator(|_, i| text(format!("answer {i}")));
    let app = common::app_with(FakeCatalog::with_agent(), Some(model.clone()), &[]).await;
    app.configure(&[("orchestrator", true)]).await;

    let first = ask(&app, GOOD_KEY, "the pelicans leave in October").await;
    app.memory_settled().await;
    let dialogs = app.memory.dialogs();
    assert_eq!(dialogs.len(), 1);
    assert_eq!(dialogs[0].collection, "helios-project-acme");
    assert_eq!(dialogs[0].dialog_id, first["helios"]["chat_id"].as_str().unwrap());
    assert_eq!(dialogs[0].title, "the pelicans leave in October");
    assert!(dialogs[0].labels.contains(&"helios".to_string()));
    assert!(dialogs[0].labels.iter().any(|l| l.starts_with("user:")));
    let speakers: Vec<&str> = dialogs[0].turns.iter().map(|t| t.speaker.as_str()).collect();
    assert_eq!(speakers, ["user", "Research Assistant"]);

    // A new chat of the same user sees it; another user does not.
    ask(&app, GOOD_KEY, "when do they leave?").await;
    let system = model.calls().last().unwrap().messages[0].plain_text();
    assert!(system.contains("Earlier in this project") && system.contains("pelicans leave in October"), "{system}");
    ask(&app, "good-key-other", "when do they leave?").await;
    let system = model.calls().last().unwrap().messages[0].plain_text();
    assert!(!system.contains("pelicans"), "{system}");

    // Singularity down: the chat still works and the trace says why there was no context.
    app.memory_settled().await;
    app.memory.down.store(true, Ordering::SeqCst);
    let completion = ask(&app, GOOD_KEY, "still there?").await;
    app.memory_settled().await;
    let run_id = completion["helios"]["run_id"].as_str().unwrap();
    let (_, detail) = app.send("GET", &format!("/api/v1/traces/{run_id}"), &[], "").await;
    let kinds: Vec<&str> = detail["events"].as_array().unwrap().iter().map(|e| e["kind"].as_str().unwrap()).collect();
    assert!(kinds.contains(&"memory.skipped"), "{kinds:?}");
    assert!(kinds.contains(&"memory.failed"), "{kinds:?}");
    app.drop_database().await;
}
