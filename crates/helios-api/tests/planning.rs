//! Planning: validation, the repair round, planner tools, structured output and the protocol Skill.

mod common;

use axum::http::StatusCode;
use helios_core::gravity::Skill;
use helios_core::providers::admin::ModelUpdate;
use helios_core::providers::{ProviderError, ProviderErrorKind, Purpose, Role};
use helios_core::specialisation::{SolverComplexity, SolverPurpose};
use helios_core::testing::catalog::{FakeCatalog, GOOD_KEY, meta, tool};
use helios_core::testing::scripted::{Script, ScriptedProvider, complex_plan, failure, simple_plan, text, tool_call};
use serde_json::{Value, json};

async fn ask(app: &common::TestApp) -> (StatusCode, Value) {
    let body =
        json!({"model": "Research Assistant", "messages": [{"role": "user", "content": "summarise the incidents"}]});
    app.send("POST", "/v1/chat/completions", &[("x-access-key", GOOD_KEY)], &body.to_string()).await
}

async fn events(app: &common::TestApp) -> Vec<Value> {
    let (_, page) = app.send("GET", "/api/v1/traces", &[], "").await;
    let run = page["items"][0]["run_id"].as_str().unwrap();
    let (_, detail) = app.send("GET", &format!("/api/v1/traces/{run}"), &[], "").await;
    detail["events"].as_array().unwrap().clone()
}

fn find<'a>(events: &'a [Value], kind: &str) -> Vec<&'a Value> {
    events.iter().filter(|e| e["kind"] == kind).map(|e| &e["payload"]).collect()
}

/// The model of the latest agent call (the orchestrator may phrase the answer afterwards).
fn last_worker(model: &ScriptedProvider) -> String {
    model.calls().into_iter().rfind(|c| c.purpose == Purpose::Worker).expect("a worker call").model
}

fn catalog() -> FakeCatalog {
    FakeCatalog {
        tools: vec![tool("jira-readonly", "Read incident tickets", r#"{"url":"http://127.0.0.1:1/mcp"}"#)],
        ..FakeCatalog::with_agent()
    }
}

fn planner(plans: Vec<Script>) -> std::sync::Arc<ScriptedProvider> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    ScriptedProvider::new(move |call, _| {
        if call.purpose == Purpose::Plan {
            let i = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            plans.get(i).cloned().unwrap_or_else(|| text("no plan left"))
        } else {
            text("the answer")
        }
    })
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn planner_discovers_tools_and_an_invalid_plan_is_repaired_once() {
    let mut broken = simple_plan();
    broken["agent_count"] = json!(3);
    broken["agents"][0]["allowed_tools"] = json!(["made-up"]);
    let model = planner(vec![
        tool_call("helios_discover_mcp_tools", json!({"query": "jira"})),
        tool_call("helios_get_mcp_tool", json!({"name": "jira-readonly"})),
        text(broken.to_string()),
        text(format!("```json\n{}\n```", simple_plan())),
    ]);
    let app = common::app_with(catalog(), Some(model.clone()), &[]).await;
    app.configure(&[("orchestrator", true), ("worker", true)]).await;

    let (status, completion) = ask(&app).await;
    assert_eq!(status, StatusCode::OK, "{completion}");
    assert_eq!(completion["choices"][0]["message"]["content"], "the answer");

    let calls = model.calls();
    let first = &calls[0];
    let system = first.messages[0].plain_text();
    assert!(system.starts_with("ORCHESTRATOR HOUSE RULES"));
    assert!(system.contains("HELIOS PLANNING PROTOCOL") && system.contains("Research Assistant"));
    assert!(!system.contains("meticulous"), "the persona prompt is not part of planning");
    assert_eq!(
        first.tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
        ["helios_discover_mcp_tools", "helios_get_mcp_tool"]
    );
    assert_eq!(first.response_format.as_ref().unwrap()["type"], "json_schema");
    // Tool results went back to the model.
    let results: Vec<String> =
        calls[2].messages.iter().filter(|m| m.role == Role::Tool).map(|m| m.plain_text()).collect();
    assert!(results[0].contains("jira-readonly"), "{results:?}");
    assert!(results[1].contains("mountable"), "{results:?}");
    // The repair round names every problem.
    let repair = calls[3].messages.last().unwrap().plain_text();
    assert!(repair.contains("agent_count") && repair.contains("made-up"), "{repair}");
    // The answer gets the persona without the planner's task, on the orchestrator's model.
    let worker = &calls[4];
    assert_eq!(worker.model, "orchestrator");
    let system = worker.messages[0].plain_text();
    assert!(system.contains("meticulous") && !system.contains("Answer the user."), "{system}");

    let events = events(&app).await;
    assert_eq!(find(&events, "decision.plan_invalid").len(), 1);
    assert_eq!(find(&events, "decision.model_selected")[0]["reason"], "orchestrator");
    assert_eq!(find(&events, "tool.called").len(), 2);
    let pool = app.pool().await;
    let tools: i64 =
        sqlx::query_scalar("SELECT count(*) FROM tool_calls WHERE source = 'builtin'").fetch_one(&pool).await.unwrap();
    assert_eq!(tools, 2);
    pool.close().await;
    app.drop_database().await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_unrepairable_plan_fails_the_run() {
    let model = planner(vec![text("I would rather chat."), text("still no JSON")]);
    let app = common::app_with(catalog(), Some(model), &[]).await;
    app.configure(&[("orchestrator", true)]).await;
    let (status, error) = ask(&app).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(error["error"]["code"], "invalid_plan");
    let events = events(&app).await;
    assert_eq!(find(&events, "decision.plan_invalid").len(), 2);
    let (_, page) = app.send("GET", "/api/v1/traces?status=failed", &[], "").await;
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    app.drop_database().await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn structured_output_is_dropped_when_refused_and_a_skill_replaces_the_protocol() {
    let model = ScriptedProvider::new(|call, _| match (call.purpose, &call.response_format) {
        (Purpose::Plan, Some(_)) => failure(ProviderError::new(ProviderErrorKind::BadRequest, "no schema with tools")),
        (Purpose::Plan, None) => text(simple_plan().to_string()),
        _ => text("ok"),
    });
    let mut catalog = catalog();
    catalog.skills =
        vec![Skill { meta: meta("s1", "planning-protocol", ""), body: "SKILL PROTOCOL: be frugal".into() }];
    let app = common::app_with(catalog, Some(model.clone()), &[]).await;
    app.configure(&[("orchestrator", true)]).await;
    let mut settings = app.core.orchestrator_settings().await.unwrap().settings.unwrap();
    settings.protocol_skill = Some("planning-protocol".into());
    app.core.save_orchestrator_settings(settings.clone()).await.unwrap();

    let (status, _) = ask(&app).await;
    assert_eq!(status, StatusCode::OK);
    let system = model.calls()[0].messages[0].plain_text();
    assert!(system.contains("SKILL PROTOCOL") && system.contains("JSON Schema of the plan"), "{system}");
    assert_eq!(find(&events(&app).await, "protocol.loaded")[0]["source"], "skill:planning-protocol");

    // A missing Skill falls back to the built-in protocol, and says so.
    settings.protocol_skill = Some("gone".into());
    app.core.save_orchestrator_settings(settings).await.unwrap();
    let (status, _) = ask(&app).await;
    assert_eq!(status, StatusCode::OK);
    let events = events(&app).await;
    assert_eq!(find(&events, "decision.protocol_fallback").len(), 1);
    assert_eq!(find(&events, "protocol.loaded")[0]["source"], "builtin");
    app.drop_database().await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_uncensored_agent_needs_an_uncensored_model() {
    let mut plan = simple_plan();
    plan["agents"][0]["requires_uncensored"] = json!(true);
    let model = planner(vec![text(plan.to_string()), text(plan.to_string())]);
    let app = common::app_with(catalog(), Some(model.clone()), &[]).await;
    app.configure(&[("orchestrator", true)]).await;
    let (status, error) = ask(&app).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(error["error"]["code"], "no_uncensored_model");

    // Adding one is all it takes: nothing has to be selected anywhere.
    app.configure_more("raw-model").await;
    let (status, completion) = ask(&app).await;
    assert_eq!(status, StatusCode::OK, "{completion}");
    assert_eq!(last_worker(&model), "raw-model");
    assert_eq!(find(&events(&app).await, "decision.model_selected")[0]["reason"], "uncensored");
    app.drop_database().await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn any_available_model_serves_agents_and_suspended_or_spent_ones_do_not() {
    let model = planner((0..8).map(|_| text(simple_plan().to_string())).collect());
    let app = common::app_with(catalog(), Some(model.clone()), &[]).await;
    let ids = app.configure(&[("orchestrator", true), ("second", true)]).await;
    let worker = || last_worker(&model);

    // The orchestrator's model is awake anyway: it serves every time, nothing else is woken.
    for _ in 0..3 {
        assert_eq!(ask(&app).await.0, StatusCode::OK);
        assert_eq!(worker(), "orchestrator");
    }
    assert!(model.calls().iter().all(|c| c.model == "orchestrator"));

    // A suspended model is passed over: here it still plans, but another one works.
    let provider = app.core.list_providers().await.unwrap()[0].id;
    designate(&app, ids[0], SolverPurpose::Text, &[SolverComplexity::High]).await;
    assert_eq!(ask(&app).await.0, StatusCode::OK);
    assert_eq!(worker(), "second");
    let suspend = ModelUpdate { enabled: Some(false), ..Default::default() };
    app.core.update_model(provider, ids[1], suspend).await.unwrap();
    assert_eq!(ask(&app).await.1["error"]["code"], "no_suitable_model");
    designate(&app, ids[0], SolverPurpose::Text, &SolverComplexity::ALL).await;

    // A provider without prepaid credits serves no agent.
    let pool = app.pool().await;
    sqlx::query("INSERT INTO quota_snapshots (provider_id, credits_remaining, billing_mode) VALUES ($1, 0, 'prepaid')")
        .bind(provider)
        .execute(&pool)
        .await
        .unwrap();
    let (status, error) = ask(&app).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{error}");
    pool.close().await;
    app.drop_database().await;
}

async fn designate(app: &common::TestApp, id: uuid::Uuid, purpose: SolverPurpose, levels: &[SolverComplexity]) {
    let provider = app.core.list_providers().await.unwrap()[0].id;
    let update =
        ModelUpdate { purposes: Some(vec![purpose]), complexities: Some(levels.to_vec()), ..Default::default() };
    app.core.update_model(provider, id, update).await.unwrap();
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn only_a_model_of_exactly_the_purpose_and_complexity_serves_an_agent() {
    use SolverComplexity::{High, Low, Medium};
    let mut plan = simple_plan();
    plan["agents"][0]["solver_complexity"] = json!("medium");
    let model = planner((0..8).map(|_| text(plan.to_string())).collect());
    let app = common::app_with(catalog(), Some(model.clone()), &[]).await;
    let ids = app.configure(&[("low", true), ("high", true), ("painter", true)]).await;
    designate(&app, ids[0], SolverPurpose::Text, &[Low]).await;
    designate(&app, ids[1], SolverPurpose::Text, &[High]).await;
    designate(&app, ids[2], SolverPurpose::Image, &[Medium]).await;

    // A level below, a level above and the right level for another purpose: none of them will do.
    let (status, error) = ask(&app).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{error}");
    assert_eq!(error["error"]["code"], "no_suitable_model");
    let message = error["error"]["message"].as_str().unwrap();
    assert!(message.contains("Text Generation at medium complexity") && message.contains("low and high"), "{message}");
    assert!(model.calls().iter().all(|c| c.purpose == Purpose::Plan), "no agent may have run");

    // The model designated for exactly that serves it, every time.
    designate(&app, ids[1], SolverPurpose::Text, &[Medium, High]).await;
    for _ in 0..3 {
        let (status, completion) = ask(&app).await;
        assert_eq!(status, StatusCode::OK, "{completion}");
        assert_eq!(last_worker(&model), "high");
    }
    let selected = events(&app).await;
    let selected = find(&selected, "decision.model_selected")[0];
    assert_eq!((&selected["solver_purpose"], &selected["solver_complexity"]), (&json!("text"), &json!("medium")));
    app.drop_database().await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_purpose_nobody_serves_fails_before_any_agent_starts() {
    let mut plan = complex_plan(&[(1, &[], false), (2, &[1], true)]);
    plan["agents"][1]["solver_purpose"] = json!("video");
    let model = planner(vec![text(plan.to_string())]);
    let app = common::app_with(catalog(), Some(model.clone()), &[]).await;
    app.configure(&[("orchestrator", true)]).await;
    let (status, error) = ask(&app).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{error}");
    assert_eq!(error["error"]["code"], "no_suitable_model");
    let message = error["error"]["message"].as_str().unwrap();
    assert!(message.contains("agent 2") && message.contains("Video Generation"), "{message}");
    assert_eq!(model.calls().len(), 1, "only the planning call");
    app.drop_database().await;
}
