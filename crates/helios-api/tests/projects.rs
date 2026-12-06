//! Projects and conversations: first visit, ownership, Agents, the identity memory and deletion.

mod common;

use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::http::StatusCode;
use helios_core::memory::Dialog;
use helios_core::testing::catalog::{FakeCatalog, GOOD_KEY, agent};
use helios_core::testing::scripted::{simple_orchestrator, text};
use serde_json::{Value, json};

const ADMIN_KEY: &str = "good-key-admin";
const OTHER_KEY: &str = "good-key-other";
const GRACE_ID: &str = "3f0c0000-0000-4000-8000-000000000002";
const PLANNER_ID: &str = "3f0c0000-0000-4000-8000-000000000003";

fn catalog() -> FakeCatalog {
    let mut catalog = FakeCatalog::with_agent();
    catalog.agents[0].image_path = Some("/media/ada/file".into());
    catalog.agents.push(agent(GRACE_ID, "Grace", "You are Grace."));
    catalog.agents.push(agent(PLANNER_ID, "Planner", "PLANNER HOUSE RULES"));
    catalog
}

/// Stand-in for Gravity's web host, which serves the Agent pictures.
async fn web_host() -> String {
    let picture = || async { ([("content-type", "image/png")], "ADA-PORTRAIT") };
    let web = axum::Router::new().route("/media/ada/file", axum::routing::get(picture));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, web).await });
    url
}

async fn call(app: &common::TestApp, key: &str, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
    let body = if body.is_null() { String::new() } else { body.to_string() };
    app.send(method, path, &[("x-access-key", key)], &body).await
}

async fn ok(app: &common::TestApp, key: &str, method: &str, path: &str, body: Value) -> Value {
    let (status, value) = call(app, key, method, path, body).await;
    assert!(status.is_success(), "{method} {path}: {status} {value}");
    value
}

async fn chat(app: &common::TestApp, key: &str, model: &str, content: &str) -> Value {
    let body = json!({"model": model, "messages": [{"role": "user", "content": content}]});
    ok(app, key, "POST", "/v1/chat/completions", body).await
}

fn identity_of(app: &common::TestApp, collection: &str) -> Option<Dialog> {
    app.memory.dialogs().into_iter().find(|d| d.collection == collection && d.dialog_id == "identity")
}

/// Identities are stored in the background.
async fn identity_named(app: &common::TestApp, collection: &str, title: &str) -> Dialog {
    for _ in 0..200 {
        if let Some(found) = identity_of(app, collection).filter(|d| d.title == title) {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("no identity {title:?}: {:?}", identity_of(app, collection));
}

fn string(value: &Value) -> String {
    value.as_str().unwrap_or_else(|| panic!("not a string: {value}")).to_string()
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_first_chat_creates_a_project_and_conversation_that_know_agent_and_user() {
    let model = simple_orchestrator(|_, i| text(format!("answer {i}")));
    let web = web_host().await;
    let app = common::app_with(catalog(), Some(model.clone()), &[("HELIOS_GRAVITY_WEB_URL", &web)]).await;
    app.configure(&[("orchestrator", true)]).await;

    let completion = chat(&app, GOOD_KEY, "Research Assistant", "hello").await;
    app.memory_settled().await;
    assert_eq!(completion["helios"]["project"], "First Project");
    let session = ok(&app, GOOD_KEY, "GET", "/v1/session", Value::Null).await;
    assert_eq!(session["user"]["username"], "Marie Curie");
    assert_eq!(session["project"]["name"], "First Project");
    assert_eq!(session["project"]["owner"]["user_id"], session["user"]["user_id"]);
    assert_eq!(session["project"]["agent"]["name"], "Research Assistant");
    assert_eq!(session["conversation"]["name"], "First Conversation");
    assert_eq!(session["conversation"]["id"], completion["helios"]["chat_id"]);
    let collection = string(&session["conversation"]["collection"]);
    let simple = |v: &Value| string(v).replace('-', "");
    assert_eq!(collection, simple(&session["project"]["id"]) + &simple(&session["conversation"]["id"]));

    let identity = identity_named(&app, &collection, "Identity of Research Assistant").await;
    let content: String = identity.turns.iter().map(|t| t.content.as_str()).collect();
    for expected in ["Your name is Research Assistant.", "An agent", "meticulous", "Marie Curie"] {
        assert!(content.contains(expected), "{expected}: {content}");
    }
    assert_eq!(identity.pictures.len(), 1);
    assert_eq!(identity.pictures[0].data, b"ADA-PORTRAIT");

    // The Agent is told its name, the user's and what it looks like.
    let system = model.calls().last().unwrap().messages[0].plain_text();
    for expected in ["Your name is Research Assistant.", "Marie Curie", "ADA-PORTRAIT"] {
        assert!(system.contains(expected), "{expected}: {system}");
    }

    // The project decides who answers, whatever `model` says.
    let completion = chat(&app, GOOD_KEY, "Grace", "and you?").await;
    assert_eq!(completion["model"], "Research Assistant");
    let again = ok(&app, GOOD_KEY, "GET", "/v1/projects", Value::Null).await;
    assert_eq!(again.as_array().unwrap().len(), 1, "no second First Project: {again}");
    app.drop_database().await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn changing_the_agent_replaces_the_identity_and_the_orchestrator_agent_guides_planning() {
    let model = simple_orchestrator(|_, i| text(format!("answer {i}")));
    let web = web_host().await;
    let app = common::app_with(catalog(), Some(model.clone()), &[("HELIOS_GRAVITY_WEB_URL", &web)]).await;
    app.configure(&[("orchestrator", true)]).await;

    let new = json!({"name": "Birds", "agent": "Research Assistant", "orchestrator_agent": "Planner"});
    let project = ok(&app, GOOD_KEY, "POST", "/v1/projects", new).await;
    let path = format!("/v1/projects/{}", string(&project["id"]));
    let first = ok(&app, GOOD_KEY, "POST", &format!("{path}/conversations"), json!({"name": "One"})).await;
    let second = ok(&app, GOOD_KEY, "POST", &format!("{path}/conversations"), json!({})).await;
    let collections = [string(&first["collection"]), string(&second["collection"])];
    assert_ne!(collections[0], collections[1], "one collection per conversation");
    for collection in &collections {
        identity_named(&app, collection, "Identity of Research Assistant").await;
    }

    chat(&app, GOOD_KEY, "Research Assistant", "plan something").await;
    let planning = model.calls()[0].messages[0].plain_text();
    assert!(planning.contains("PLANNER HOUSE RULES") && !planning.contains("ORCHESTRATOR HOUSE RULES"), "{planning}");

    let updated = ok(&app, GOOD_KEY, "PATCH", &path, json!({"agent": "Grace", "orchestrator_agent": ""})).await;
    assert_eq!(updated["agent"]["name"], "Grace");
    assert_eq!(updated["orchestrator_agent"], Value::Null);
    for collection in &collections {
        let identity = identity_named(&app, collection, "Identity of Grace").await;
        assert!(identity.pictures.is_empty(), "the old picture is gone");
        assert!(!identity.turns.iter().any(|t| t.content.contains("meticulous")));
    }
    let before = model.calls().len();
    let completion = chat(&app, GOOD_KEY, "Research Assistant", "and now?").await;
    assert_eq!(completion["model"], "Grace");
    let planning = model.calls()[before].messages[0].plain_text();
    assert!(planning.contains("ORCHESTRATOR HOUSE RULES"), "back to the system default: {planning}");
    app.drop_database().await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn only_owners_and_administrators_see_a_project_and_only_owners_change_it() {
    let model = simple_orchestrator(|_, _| text("ok"));
    let app = common::app_with(catalog(), Some(model), &[]).await;
    app.configure(&[("orchestrator", true)]).await;

    let mine = chat(&app, GOOD_KEY, "Research Assistant", "secret plans").await;
    let chat_id = string(&mine["helios"]["chat_id"]);
    let project = format!("/v1/projects/{}", string(&mine["helios"]["project_id"]));
    let conversation = format!("/v1/conversations/{chat_id}");

    // Someone else sees nothing, and gets their own First Project.
    let listed = ok(&app, OTHER_KEY, "GET", "/v1/projects", Value::Null).await;
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_ne!(listed[0]["id"], mine["helios"]["project_id"]);
    for (method, path, body) in [
        ("GET", project.clone(), Value::Null),
        ("PATCH", project.clone(), json!({"name": "x"})),
        ("DELETE", project.clone(), Value::Null),
        ("GET", conversation.clone(), Value::Null),
        ("DELETE", conversation.clone(), Value::Null),
        ("POST", format!("{conversation}/activate"), Value::Null),
        ("GET", format!("{project}/conversations"), Value::Null),
        ("POST", format!("{project}/conversations"), json!({})),
    ] {
        let (status, error) = call(&app, OTHER_KEY, method, &path, body).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}: {error}");
    }

    // An administrator sees everything but changes nothing of another user.
    let all = ok(&app, ADMIN_KEY, "GET", "/v1/projects", Value::Null).await;
    assert_eq!(all.as_array().unwrap().len(), 3, "{all}");
    let own = ok(&app, ADMIN_KEY, "GET", "/v1/projects?own=true", Value::Null).await;
    assert_eq!(own.as_array().unwrap().len(), 1);
    let detail = ok(&app, ADMIN_KEY, "GET", &conversation, Value::Null).await;
    assert_eq!(detail["messages"][0]["content"], "secret plans");
    assert!(detail["messages"][0].get("tool_call_id").is_some_and(Value::is_null), "the field is there");
    for (method, path, body) in [
        ("PATCH", project.clone(), json!({"name": "x"})),
        ("DELETE", project.clone(), Value::Null),
        ("DELETE", conversation.clone(), Value::Null),
        ("POST", format!("{project}/conversations"), json!({})),
    ] {
        let (status, error) = call(&app, ADMIN_KEY, method, &path, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {error}");
    }
    let body = json!({"model": "Research Assistant", "messages": [{"role": "user", "content": "hi"}]}).to_string();
    let headers = [("x-access-key", ADMIN_KEY), ("x-helios-chat-id", chat_id.as_str())];
    let (status, _) = app.send("POST", "/v1/chat/completions", &headers, &body).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "an administrator does not chat as someone else");

    // Another user's project id in the header is not found, and not taken as a new name.
    let id = string(&mine["helios"]["project_id"]);
    let headers = [("x-access-key", OTHER_KEY), ("x-helios-project", id.as_str())];
    let (status, _) = app.send("POST", "/v1/chat/completions", &headers, &body).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Names are unique per owner only.
    ok(&app, GOOD_KEY, "POST", "/v1/projects", json!({"name": "Birds"})).await;
    ok(&app, OTHER_KEY, "POST", "/v1/projects", json!({"name": "Birds"})).await;
    let (status, error) = call(&app, GOOD_KEY, "POST", "/v1/projects", json!({"name": "birds"})).await;
    assert_eq!((status, error["error"]["code"].as_str()), (StatusCode::CONFLICT, Some("conflict")));
    app.drop_database().await;
}

/// Rows of any table that still belong to a conversation, including events that were queued.
async fn left_of(app: &common::TestApp, chat_id: String) -> i64 {
    app.core.flush().await;
    let pool = app.pool().await;
    let count = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM chats WHERE id = $1) \
         + (SELECT count(*) FROM messages WHERE chat_id = $1) \
         + (SELECT count(*) FROM memory_turns WHERE chat_id = $1) \
         + (SELECT count(*) FROM active_conversations WHERE chat_id = $1) \
         + (SELECT count(*) FROM runs WHERE chat_id = $1) \
         + (SELECT count(*) FROM trace_events WHERE chat_id = $1) \
         + (SELECT count(*) FROM llm_calls l JOIN runs r ON r.id = l.run_id WHERE r.chat_id = $1) \
         + (SELECT count(*) FROM llm_calls l WHERE l.run_id IS NOT NULL \
            AND NOT EXISTS (SELECT 1 FROM runs r WHERE r.id = l.run_id))",
    )
    .bind(uuid::Uuid::parse_str(&chat_id).unwrap())
    .fetch_one(&pool)
    .await
    .unwrap();
    pool.close().await;
    count
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn deleting_removes_the_collections_even_after_an_outage() {
    let model = simple_orchestrator(|_, _| text("ok"));
    let app = common::app_with(catalog(), Some(model), &[]).await;
    app.configure(&[("orchestrator", true)]).await;

    let first = chat(&app, GOOD_KEY, "Research Assistant", "one").await;
    app.memory_settled().await;
    let project = format!("/v1/projects/{}", string(&first["helios"]["project_id"]));
    let second = ok(&app, GOOD_KEY, "POST", &format!("{project}/conversations"), json!({})).await;
    let collection = string(&second["collection"]);
    identity_named(&app, &collection, "Identity of Research Assistant").await;
    // The new conversation is the active one and has its own memory.
    let completion = chat(&app, GOOD_KEY, "Research Assistant", "two").await;
    assert_eq!(completion["helios"]["chat_id"], second["id"]);
    app.memory_settled().await;

    let (status, _) =
        call(&app, GOOD_KEY, "DELETE", &format!("/v1/conversations/{}", string(&second["id"])), Value::Null).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(app.memory.deleted_collections(), std::slice::from_ref(&collection));
    assert!(app.memory.dialogs().iter().all(|d| d.collection != collection));
    assert_eq!(left_of(&app, string(&second["id"])).await, 0, "the conversation left rows behind");
    assert!(left_of(&app, string(&first["helios"]["chat_id"])).await > 0, "the other one is untouched");
    // Without an active conversation the latest one takes over.
    let session = ok(&app, GOOD_KEY, "GET", "/v1/session", Value::Null).await;
    assert_eq!(session["conversation"]["id"], first["helios"]["chat_id"]);
    let remaining = string(&session["conversation"]["collection"]);

    app.memory.down.store(true, Ordering::SeqCst);
    let (status, _) = call(&app, GOOD_KEY, "DELETE", &project, Value::Null).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(app.memory.deleted_collections().len(), 1, "Singularity is down");
    app.memory.down.store(false, Ordering::SeqCst);
    app.core.purge_collections().await;
    assert_eq!(app.memory.deleted_collections(), [collection, remaining]);

    assert_eq!(left_of(&app, string(&first["helios"]["chat_id"])).await, 0, "the project left rows behind");

    // Nothing left: the next visit starts over.
    let session = ok(&app, GOOD_KEY, "GET", "/v1/session", Value::Null).await;
    assert_eq!(session["project"]["name"], "First Project");
    assert_eq!(session["project"]["agent"], Value::Null);
    app.drop_database().await;
}
