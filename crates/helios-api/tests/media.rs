//! Pictures, video and audio of an answer reach the client of the chat endpoint.

mod common;

use axum::http::StatusCode;
use helios_core::media::{Media, MediaKind};
use helios_core::providers::Purpose;
use helios_core::testing::catalog::{FakeCatalog, GOOD_KEY};
use helios_core::testing::scripted::{Script, ScriptedProvider, complex_plan, simple_plan, text};
use serde_json::{Value, json};

const PICTURE: &str = "data:image/png;base64,AAAA";
const VIDEO: &str = "data:video/mp4;base64,BBBB";
const AUDIO: &str = "data:audio/mpeg;base64,CCCC";

fn producing(answer: &str, urls: &[(MediaKind, &str)]) -> Script {
    let media = urls.iter().map(|(kind, url)| Media { kind: *kind, url: url.to_string() }).collect();
    Script { media, ..text(answer) }
}

fn body(messages: Value, stream: bool) -> String {
    json!({"model": "Research Assistant", "messages": messages, "stream": stream}).to_string()
}

fn ask() -> Value {
    json!([{"role": "user", "content": "show me"}])
}

/// The deltas of a streamed answer.
async fn deltas(app: &common::TestApp) -> Vec<Value> {
    let (status, _, stream) =
        app.raw("POST", "/v1/chat/completions", &[("x-access-key", GOOD_KEY)], &body(ask(), true)).await;
    assert_eq!(status, StatusCode::OK, "{stream}");
    stream
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l.strip_prefix("data: ")?).ok())
        .map(|chunk| chunk["choices"][0]["delta"].clone())
        .collect()
}

fn urls(deltas: &[Value], list: &str, key: &str) -> Vec<String> {
    deltas
        .iter()
        .flat_map(|d| d[list].as_array().cloned().unwrap_or_default())
        .map(|part| part[key]["url"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn files_of_an_answer_are_streamed_and_returned_once() {
    let model = ScriptedProvider::new(|call, _| match call.purpose {
        // Whatever the planner's model sends besides the plan is not the user's.
        Purpose::Plan => producing(&simple_plan().to_string(), &[(MediaKind::Image, "data:image/png;base64,PLAN")]),
        _ => producing(
            "",
            &[
                (MediaKind::Image, PICTURE),
                (MediaKind::Video, VIDEO),
                (MediaKind::Audio, AUDIO),
                (MediaKind::Image, PICTURE),
            ],
        ),
    });
    let app = common::app_with(FakeCatalog::with_agent(), Some(model), &[]).await;
    app.configure(&[("orchestrator", true)]).await;

    let streamed = deltas(&app).await;
    assert_eq!(urls(&streamed, "images", "image_url"), [PICTURE]);
    assert_eq!(urls(&streamed, "videos", "video_url"), [VIDEO]);
    assert_eq!(urls(&streamed, "audios", "audio_url"), [AUDIO]);

    let (status, completion) =
        app.send("POST", "/v1/chat/completions", &[("x-access-key", GOOD_KEY)], &body(ask(), false)).await;
    assert_eq!(status, StatusCode::OK, "{completion}");
    let message = &completion["choices"][0]["message"];
    assert_eq!(message["images"], json!([{"type": "image_url", "image_url": {"url": PICTURE}}]));
    assert_eq!(message["videos"][0]["video_url"]["url"], VIDEO);
    assert_eq!(message["audios"][0]["audio_url"]["url"], AUDIO);

    // An answer without any text can be sent back as history.
    let chat = completion["helios"]["chat_id"].as_str().unwrap();
    let next = json!([{"role": "user", "content": "show me"}, {"role": "assistant", "content": ""},
        {"role": "user", "content": "again"}]);
    let headers = [("x-access-key", GOOD_KEY), ("x-helios-chat-id", chat)];
    let (status, completion) = app.send("POST", "/v1/chat/completions", &headers, &body(next, false)).await;
    assert_eq!(status, StatusCode::OK, "{completion}");
    app.drop_database().await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn worker_files_reach_the_client_and_undeliverable_ones_are_named() {
    let model = ScriptedProvider::new(|call, _| match call.purpose {
        Purpose::Plan => text(complex_plan(&[(1, &[], true)]).to_string()),
        Purpose::Worker => {
            producing("drawn", &[(MediaKind::Image, PICTURE), (MediaKind::Video, "https://127.0.0.1/secret.mp4")])
        }
        _ => text("Done."),
    });
    let app = common::app_with(FakeCatalog::with_agent(), Some(model.clone()), &[]).await;
    app.configure(&[("orchestrator", true)]).await;

    let streamed = deltas(&app).await;
    assert_eq!(urls(&streamed, "images", "image_url"), [PICTURE]);
    assert!(urls(&streamed, "videos", "video_url").is_empty());
    let said: String = streamed.iter().filter_map(|d| d["content"].as_str()).collect();
    assert!(said.contains("video could not be delivered") && !said.contains("secret.mp4"), "{said}");

    let synthesis = model.calls().into_iter().find(|c| c.purpose == Purpose::Synthesis).unwrap();
    let results = synthesis.messages.last().unwrap().plain_text();
    assert!(results.contains("\"media_shown_to_user\":[\"image\"]"), "{results}");
    app.drop_database().await;
}
