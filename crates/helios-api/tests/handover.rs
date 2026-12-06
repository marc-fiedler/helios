//! What reaches a worker: its task, and nothing of the persona, the conversation or the plan.

mod common;

use axum::http::StatusCode;
use helios_core::media::{Media, MediaKind};
use helios_core::providers::admin::ModelUpdate;
use helios_core::providers::{Purpose, Role};
use helios_core::specialisation::SolverPurpose;
use helios_core::testing::catalog::{FakeCatalog, GOOD_KEY};
use helios_core::testing::scripted::{Script, ScriptedProvider, simple_plan, text};
use serde_json::json;

const PICTURE: &str = "data:image/png;base64,AAAA";
const PROMPT: &str = "Astronaut riding a horse on the moon";

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_picture_model_gets_the_prompt_alone_and_the_orchestrator_answers() {
    let mut plan = simple_plan();
    plan["agents"][0]["solver_purpose"] = json!("image");
    plan["agents"][0]["system_prompt"] = json!(PROMPT);
    let model = ScriptedProvider::new(move |call, _| match call.purpose {
        Purpose::Plan => text(plan.to_string()),
        Purpose::Worker => Script { media: vec![Media { kind: MediaKind::Image, url: PICTURE.into() }], ..text("") },
        _ => text("Here is your picture."),
    });
    let app = common::app_with(FakeCatalog::with_agent(), Some(model.clone()), &[]).await;
    let ids = app.configure(&[("orchestrator", true), ("painter", true)]).await;
    let provider = app.core.list_providers().await.unwrap()[0].id;
    let paints = ModelUpdate { purposes: Some(vec![SolverPurpose::Image]), ..Default::default() };
    app.core.update_model(provider, ids[1], paints).await.unwrap();

    let body = json!({
        "model": "Research Assistant",
        "messages": [
            {"role": "system", "content": "CLIENT RULES"},
            {"role": "user", "content": "earlier question"},
            {"role": "assistant", "content": "earlier answer"},
            {"role": "user", "content": "try the astronaut again"},
        ],
        "tools": [{"type": "function", "function": {"name": "shell_run", "parameters": {"type": "object"}}}],
    });
    let (status, completion) =
        app.send("POST", "/v1/chat/completions", &[("x-access-key", GOOD_KEY)], &body.to_string()).await;
    assert_eq!(status, StatusCode::OK, "{completion}");
    assert_eq!(completion["choices"][0]["message"]["content"], "Here is your picture.");
    assert_eq!(completion["choices"][0]["message"]["images"][0]["image_url"]["url"], PICTURE);

    let calls = model.calls();
    let painter = calls.iter().find(|c| c.purpose == Purpose::Worker).unwrap();
    assert!(painter.generate_image);
    assert_eq!(painter.model, "painter");
    assert_eq!(painter.messages.len(), 1);
    assert_eq!((painter.messages[0].role, painter.messages[0].plain_text().as_str()), (Role::User, PROMPT));
    assert!(painter.tools.is_empty() && painter.mcp_servers.is_empty() && painter.response_format.is_none());

    // The persona and the client's tools stay with the orchestrator, which phrases the answer.
    let answer = calls.last().unwrap();
    assert_eq!((answer.purpose, answer.model.as_str()), (Purpose::Synthesis, "orchestrator"));
    assert!(answer.messages[0].plain_text().contains("meticulous"));
    assert_eq!(answer.tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["shell_run"]);
    assert!(calls[0].messages[0].plain_text().contains("What workers receive"));
    app.drop_database().await;
}

/// The planner runs under the orchestrator's own instructions; what it writes must not become part
/// of the system prompt that answers the user.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_direct_answer_gets_the_agents_system_prompt_and_nothing_the_planner_wrote() {
    let mut plan = simple_plan();
    plan["agents"][0]["system_prompt"] = json!("You are somebody else entirely.");
    let model = ScriptedProvider::new(move |call, _| match call.purpose {
        Purpose::Plan => text(plan.to_string()),
        _ => text("answer"),
    });
    let app = common::app_with(FakeCatalog::with_agent(), Some(model.clone()), &[]).await;
    app.configure(&[("orchestrator", true)]).await;

    let body = json!({"model": "Research Assistant", "messages": [{"role": "user", "content": "who are you?"}]});
    let (status, completion) =
        app.send("POST", "/v1/chat/completions", &[("x-access-key", GOOD_KEY)], &body.to_string()).await;
    assert_eq!(status, StatusCode::OK, "{completion}");

    let system = model.calls()[1].messages[0].plain_text();
    assert!(system.starts_with("You are a meticulous research assistant."), "{system}");
    assert!(!system.contains("somebody else") && !system.contains("Your task"), "{system}");
    app.drop_database().await;
}
