//! A run that uses an MCP server granted by the plan.

mod common;

use std::sync::Arc;

use axum::http::StatusCode;
use helios_core::providers::{Purpose, Role};
use helios_core::testing::catalog::{FakeCatalog, GOOD_KEY, tool};
use helios_core::testing::mcp_server::{Seen, spawn};
use helios_core::testing::scripted::{ScriptedProvider, simple_plan, text, tool_call};
use serde_json::{Value, json};

async fn ask(app: &common::TestApp) -> (StatusCode, Value) {
    let body = json!({"model": "Research Assistant", "messages": [{"role": "user", "content": "any outages?"}]});
    app.send("POST", "/v1/chat/completions", &[("x-access-key", GOOD_KEY)], &body.to_string()).await
}

fn plan_with(tool_name: &str) -> Value {
    let mut plan = simple_plan();
    plan["discovered_tools"] = json!([{"name": tool_name, "purpose": "incidents"}]);
    plan["agents"][0]["allowed_tools"] = json!([tool_name]);
    plan
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_worker_calls_the_granted_server_with_resolved_secrets() {
    let seen = Arc::new(Seen::default());
    let url = spawn(seen.clone()).await;
    let body = json!({"url": url, "headers": {"Authorization": "Bearer ${Nebula.Jira.Token}"}}).to_string();
    let catalog = FakeCatalog {
        tools: vec![tool("jira-readonly", "incidents", &body), tool("local-shell", "x", r#"{"command":"sh"}"#)],
        ..FakeCatalog::with_agent()
    };
    let model = ScriptedProvider::new(|call, _| {
        let results = call.messages.iter().filter(|m| m.role == Role::Tool).count();
        match call.purpose {
            Purpose::Plan if results == 0 => tool_call("helios_get_mcp_tool", json!({"name": "jira-readonly"})),
            Purpose::Plan => text(plan_with("jira-readonly").to_string()),
            _ if results == 0 => tool_call("jira-readonly__search", json!({"query": "outage"})),
            _ => text("One outage: INC-1."),
        }
    });
    let app = common::app_with(catalog, Some(model.clone()), &[]).await;
    app.configure(&[("orchestrator", true)]).await;

    let (status, completion) = ask(&app).await;
    assert_eq!(status, StatusCode::OK, "{completion}");
    assert_eq!(completion["choices"][0]["message"]["content"], "One outage: INC-1.");
    assert_eq!(*seen.searches.lock().unwrap(), ["outage"]);
    assert!(seen.authorization.lock().unwrap().iter().all(|a| a == "Bearer env-jira-token"));

    let calls = model.calls();
    // The planner learned the functions.
    let described = calls[1].messages.last().unwrap().plain_text();
    assert!(described.contains("\"mountable\":true") && described.contains("Search incident tickets"), "{described}");
    assert!(!described.contains("env-jira-token"));
    // The worker was offered exactly the granted server's functions and got the result back.
    let worker = &calls[2];
    assert!(worker.tools.iter().all(|t| t.name.starts_with("jira-readonly__")), "{:?}", worker.tools);
    assert!(calls[3].messages.last().unwrap().plain_text().contains("INC-1"));

    let (_, page) = app.send("GET", "/api/v1/traces", &[], "").await;
    let run = page["items"][0]["run_id"].as_str().unwrap();
    let (_, detail) = app.send("GET", &format!("/api/v1/traces/{run}"), &[], "").await;
    let mcp: Vec<&Value> = detail["tool_calls"].as_array().unwrap().iter().filter(|t| t["source"] == "mcp").collect();
    assert_eq!(mcp.len(), 1);
    assert_eq!(mcp[0]["name"], "jira-readonly__search");
    assert_eq!(mcp[0]["arguments"]["query"], "outage");
    assert!(!detail.to_string().contains("env-jira-token"), "resolved secret leaked into the trace");
    assert!(detail["events"].to_string().contains("decision.tool_granted"));
    app.drop_database().await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn unmountable_tools_fail_plan_validation_and_tool_loops_end() {
    let catalog = FakeCatalog {
        tools: vec![
            tool("local-shell", "x", r#"{"command":"sh"}"#),
            tool("jira-readonly", "i", r#"{"url":"http://127.0.0.1:1/mcp"}"#),
        ],
        ..FakeCatalog::with_agent()
    };
    let model = ScriptedProvider::new(|_, _| text(plan_with("local-shell").to_string()));
    let app = common::app_with(catalog, Some(model.clone()), &[]).await;
    app.configure(&[("orchestrator", true)]).await;
    let (status, error) = ask(&app).await;
    assert_eq!((status, error["error"]["code"].as_str()), (StatusCode::BAD_GATEWAY, Some("invalid_plan")));
    assert!(error["error"]["message"].as_str().unwrap().contains("stdio"), "{error}");
    app.drop_database().await;

    // A model that never stops calling tools is cut off.
    let catalog = FakeCatalog::with_agent();
    let model = ScriptedProvider::new(|_, _| tool_call("helios_discover_mcp_tools", json!({"query": ""})));
    let app = common::app_with(catalog, Some(model.clone()), &[("HELIOS_MAX_TOOL_ROUNDS", "3")]).await;
    app.configure(&[("orchestrator", true)]).await;
    let (status, error) = ask(&app).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{error}");
    assert!(model.calls().len() <= 5, "{}", model.calls().len());
    assert_eq!(model.calls().last().unwrap().tool_choice, Some(json!("none")));
    app.drop_database().await;
}
