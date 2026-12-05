//! Workers are woken one at a time: the next model only when the chosen one does not answer.

mod common;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use helios_core::providers::admin::ModelUpdate;
use helios_core::providers::{ProviderError, ProviderErrorKind, Purpose};
use helios_core::specialisation::{SolverComplexity, SolverPurpose};
use helios_core::testing::catalog::{FakeCatalog, GOOD_KEY};
use helios_core::testing::scripted::{Script, ScriptedProvider, complex_plan, failure, simple_plan, text, tool_call};
use serde_json::{Value, json};

async fn ask(app: &common::TestApp) -> (StatusCode, Value) {
    let body = json!({"model": "Research Assistant", "messages": [{"role": "user", "content": "hello"}]});
    app.send("POST", "/v1/chat/completions", &[("x-access-key", GOOD_KEY)], &body.to_string()).await
}

/// A planner that only plans, and the workers `names`, all for low and medium complexity.
async fn setup(app: &common::TestApp, names: &[&str]) {
    let mut models = vec![("planner", true)];
    models.extend(names.iter().map(|n| (*n, true)));
    let ids = app.configure(&models).await;
    let provider = app.core.list_providers().await.unwrap()[0].id;
    let only_high = ModelUpdate { complexities: Some(vec![SolverComplexity::High]), ..Default::default() };
    app.core.update_model(provider, ids[0], only_high).await.unwrap();
}

fn workers(model: &ScriptedProvider) -> Vec<String> {
    model.calls().into_iter().filter(|c| c.purpose == Purpose::Worker).map(|c| c.model).collect()
}

/// Plans SIMPLE; `worker` answers by model name.
fn script(worker: impl Fn(&str) -> Script + Send + Sync + 'static) -> Arc<ScriptedProvider> {
    ScriptedProvider::new(move |call, _| match call.purpose {
        Purpose::Plan => text(simple_plan().to_string()),
        _ => worker(&call.model),
    })
}

fn down() -> Script {
    failure(ProviderError::new(ProviderErrorKind::Server, "the endpoint is down"))
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn another_model_is_woken_only_when_the_chosen_one_fails_and_then_stays_in_use() {
    let model = script(|name| if name == "a-dead" { down() } else { text("done") });
    let app = common::app_with(FakeCatalog::with_agent(), Some(model.clone()), &[]).await;
    setup(&app, &["a-dead", "b-alive", "c-spare"]).await;

    for _ in 0..3 {
        let (status, completion) = ask(&app).await;
        assert_eq!(status, StatusCode::OK, "{completion}");
        assert_eq!(completion["choices"][0]["message"]["content"], "done");
    }
    assert_eq!(workers(&model), ["a-dead", "b-alive", "b-alive", "b-alive"]);
    app.drop_database().await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_silent_model_is_replaced_after_the_response_timeout() {
    let model = script(|name| match name {
        "a-silent" => Script { delay: Duration::from_secs(60), ..text("late") },
        _ => text("done"),
    });
    let timeout = [("HELIOS_MODEL_RESPONSE_TIMEOUT_SECS", "1")];
    let app = common::app_with(FakeCatalog::with_agent(), Some(model.clone()), &timeout).await;
    setup(&app, &["a-silent", "b-quick"]).await;

    let (status, completion) = ask(&app).await;
    assert_eq!(status, StatusCode::OK, "{completion}");
    assert_eq!(completion["choices"][0]["message"]["content"], "done");
    assert_eq!(workers(&model), ["a-silent", "b-quick"]);
    app.drop_database().await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_model_that_already_acted_is_not_replaced() {
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let model = script(move |_| match calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
        0 => tool_call("anything", json!({})),
        _ => down(),
    });
    let app = common::app_with(FakeCatalog::with_agent(), Some(model.clone()), &[]).await;
    setup(&app, &["first", "second"]).await;

    assert_eq!(ask(&app).await.0, StatusCode::BAD_GATEWAY);
    assert_eq!(workers(&model), ["first", "first"]);
    app.drop_database().await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn sleeping_models_are_woken_one_at_a_time_and_agents_share_an_awake_one() {
    let mut plan = complex_plan(&[(1, &[], true), (2, &[], true), (3, &[], true)]);
    plan["agents"][2]["solver_complexity"] = json!("low");
    let started: Arc<Mutex<Vec<(String, Instant)>>> = Arc::default();
    let seen = started.clone();
    let model = ScriptedProvider::new(move |call, _| match call.purpose {
        Purpose::Plan => text(plan.to_string()),
        Purpose::Worker => {
            seen.lock().unwrap().push((call.model.clone(), Instant::now()));
            Script { delay: Duration::from_millis(400), ..text("done") }
        }
        _ => text("summary"),
    });
    let app = common::app_with(FakeCatalog::with_agent(), Some(model.clone()), &[]).await;
    let ids = app.configure(&[("planner", true), ("medium", true), ("low", true), ("spare", true)]).await;
    let provider = app.core.list_providers().await.unwrap()[0].id;
    use SolverComplexity::{High, Low, Medium};
    for (id, level) in [(ids[0], High), (ids[1], Medium), (ids[2], Low), (ids[3], Medium)] {
        let update = ModelUpdate {
            purposes: Some(vec![SolverPurpose::Text]),
            complexities: Some(vec![level]),
            ..Default::default()
        };
        app.core.update_model(provider, id, update).await.unwrap();
    }

    let (status, completion) = ask(&app).await;
    assert_eq!(status, StatusCode::OK, "{completion}");
    let started = started.lock().unwrap().clone();
    let names: Vec<&str> = started.iter().map(|(name, _)| name.as_str()).collect();
    assert!(!names.contains(&"spare"), "{names:?}");
    assert_eq!(names.iter().filter(|n| **n == "medium").count(), 2, "{names:?}");
    // The two sleeping models did not start together.
    let first = |name: &str| started.iter().find(|(n, _)| n == name).unwrap().1;
    let (a, b) = (first("medium"), first("low"));
    assert!(a.max(b) - a.min(b) >= Duration::from_millis(400), "{names:?}");
    app.drop_database().await;
}
