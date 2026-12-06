//! Chats reach Singularity and come back as context; Singularity being down never fails a chat.

mod common;

use std::sync::atomic::Ordering;

use axum::http::StatusCode;
use helios_core::media::{Media, MediaKind};
use helios_core::memory::Dialog;
use helios_core::providers::Purpose;
use helios_core::testing::catalog::{FakeCatalog, GOOD_KEY};
use helios_core::testing::scripted::{Script, ScriptedProvider, simple_orchestrator, simple_plan, text};
use serde_json::{Value, json};

/// The uploaded turn loops, without the identity memory every conversation also holds.
fn turns_stored(app: &common::TestApp) -> Vec<Dialog> {
    app.memory.dialogs().into_iter().filter(|d| d.dialog_id != "identity").collect()
}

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
    let dialogs = turns_stored(&app);
    assert_eq!(dialogs.len(), 1);
    assert_eq!(dialogs[0].collection.len(), 64, "both ids");
    let chat_id = first["helios"]["chat_id"].as_str().unwrap();
    assert_eq!(dialogs[0].dialog_id, format!("{chat_id}/0"));
    assert_eq!(dialogs[0].previous, None);
    assert_eq!(dialogs[0].title, "the pelicans leave in October");
    assert!(dialogs[0].labels.contains(&"helios".to_string()));
    assert!(dialogs[0].labels.iter().any(|l| l.starts_with("user:")));
    let speakers: Vec<&str> = dialogs[0].turns.iter().map(|t| t.speaker.as_str()).collect();
    assert_eq!(speakers, ["user", "Research Assistant"]);

    // A later request of the same conversation that does not resend the turn gets it back; another
    // user, who has a project of the same name, does not.
    ask(&app, GOOD_KEY, "when do they leave?").await;
    let system = model.calls().last().unwrap().messages[0].plain_text();
    assert!(
        system.contains("Earlier in this conversation") && system.contains("pelicans leave in October"),
        "{system}"
    );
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

/// Every finished request/answer pair is its own dialog: chained, tagged with the plan's topics and
/// carrying the pictures of the question and of the answer.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn turns_are_uploaded_one_by_one_with_topics_and_pictures() {
    const PNG: &str = "data:image/png;base64,iVBORw0KGgo=";
    let model = ScriptedProvider::new(|call, _| {
        if call.purpose == Purpose::Plan {
            let mut plan = simple_plan();
            plan["topics"] = json!(["  Pelican Migration. "]);
            text(plan.to_string())
        } else {
            text(format!("![map]({PNG})"))
        }
    });
    let app = common::app_with(FakeCatalog::with_agent(), Some(model.clone()), &[]).await;
    app.configure(&[("orchestrator", true)]).await;

    let question =
        json!([{"type": "text", "text": "where do they go?"}, {"type": "image_url", "image_url": {"url": PNG}}]);
    let mut messages = vec![json!({"role": "user", "content": question})];
    let mut chat_id = String::new();
    for follow_up in ["and when?", "thanks"] {
        let body = json!({"model": "Research Assistant", "messages": messages});
        let (status, completion) =
            app.send("POST", "/v1/chat/completions", &[("x-access-key", GOOD_KEY)], &body.to_string()).await;
        assert_eq!(status, StatusCode::OK, "{completion}");
        app.memory_settled().await;
        chat_id = completion["helios"]["chat_id"].as_str().unwrap().to_string();
        messages.push(completion["choices"][0]["message"].clone());
        messages.push(json!({"role": "user", "content": follow_up}));
    }

    let dialogs = turns_stored(&app);
    assert_eq!(dialogs.len(), 2, "{dialogs:?}");
    assert_eq!(dialogs[0].turns.len(), 2, "one request and one answer");
    assert_eq!(dialogs[1].previous.as_deref(), Some(format!("{chat_id}/0").as_str()));
    assert_eq!(dialogs[1].topics, ["pelican migration"]);
    let pictures: Vec<u32> = dialogs[0].pictures.iter().map(|p| p.turn).collect();
    assert_eq!(pictures, [0, 1], "one from the user, one from the answer");
    assert!(dialogs[0].turns.iter().all(|t| !t.content.contains("base64")));
    // The second planning call was told the topic of the first.
    let plans: Vec<_> = model.calls().into_iter().filter(|c| c.purpose == Purpose::Plan).collect();
    assert!(plans[1].messages[0].plain_text().contains("- pelican migration"));
    app.drop_database().await;
}

/// A picture the model returns as a file, with no text at all, is part of its turn in memory.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_generated_picture_is_part_of_the_turn() {
    let model = ScriptedProvider::new(|call, _| {
        if call.purpose == Purpose::Plan {
            text(simple_plan().to_string())
        } else {
            let url = "data:image/png;base64,iVBORw0KGgo=".to_string();
            Script { media: vec![Media { kind: MediaKind::Image, url }], ..text("") }
        }
    });
    let app = common::app_with(FakeCatalog::with_agent(), Some(model), &[]).await;
    app.configure(&[("orchestrator", true)]).await;

    ask(&app, GOOD_KEY, "draw a pelican").await;
    app.memory_settled().await;

    let dialogs = turns_stored(&app);
    assert_eq!(dialogs.len(), 1, "{dialogs:?}");
    assert_eq!(dialogs[0].turns.len(), 2);
    let pictures = &dialogs[0].pictures;
    assert_eq!(pictures.len(), 1, "{pictures:?}");
    assert_eq!((pictures[0].turn, pictures[0].content_type.as_str()), (1, "image/png"));
    assert_eq!(pictures[0].data, b"\x89PNG\r\n\x1a\n");
    app.drop_database().await;
}
