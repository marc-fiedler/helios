//! The MCP pool and toolset against an in-process server.

use std::sync::Arc;

use helios_core::mcp::pool::McpPool;
use helios_core::mcp::spec::{McpServerSpec, normalize};
use helios_core::mcp::toolset::{McpToolset, RESULT_LIMIT};
use helios_core::runs::agent_loop::ToolExecutor;
use helios_core::testing::mcp_server::{Seen, spawn};
use serde_json::json;

fn spec(url: &str) -> McpServerSpec {
    let body = json!({"url": url, "headers": {"Authorization": "Bearer mcp-token"}}).to_string();
    normalize("jira-readonly", &body, false).unwrap()
}

#[tokio::test]
async fn lists_calls_truncates_and_reports_errors() {
    let seen = Arc::new(Seen::default());
    let url = spawn(seen.clone()).await;
    let pool = McpPool::default();
    let server = pool.open(&spec(&url)).await.expect("connect");
    let again = pool.open(&spec(&url)).await.expect("shared");
    assert!(Arc::ptr_eq(&server, &again), "one connection per server");
    assert!(seen.authorization.lock().unwrap().iter().all(|a| a == "Bearer mcp-token"));
    assert!(!seen.authorization.lock().unwrap().is_empty(), "configured headers are sent");

    let mut tools = McpToolset::default();
    tools.add(server);
    let mut names: Vec<String> = tools.specs().into_iter().map(|t| t.name).collect();
    names.sort();
    assert_eq!(
        names,
        ["jira-readonly__broken", "jira-readonly__chart", "jira-readonly__dump", "jira-readonly__search"]
    );
    assert_eq!(tools.source("jira-readonly__search"), Some("mcp"));
    assert_eq!(tools.source("search"), None);

    let found = tools.execute("jira-readonly__search", json!({"query": "db"})).await;
    assert!(!found.is_error && found.content.contains("INC-1: outage matching db"), "{found:?}");
    assert_eq!(*seen.searches.lock().unwrap(), ["db"]);

    let big = tools.execute("jira-readonly__dump", json!({})).await;
    assert!(big.content.ends_with("[truncated]") && big.content.len() < RESULT_LIMIT + 40);
    assert_eq!(big.full.as_ref().map(String::len), Some(40_000));

    // Files go to the user, not as base64 to the model, unless addressed to the model alone.
    let chart = tools.execute("jira-readonly__chart", json!({})).await;
    assert_eq!(chart.media.len(), 1, "{chart:?}");
    assert_eq!(chart.media[0].url, "data:image/png;base64,Y2hhcnQ=");
    assert!(chart.content.starts_with("[image delivered to the user]"), "{chart:?}");
    assert!(!chart.content.contains("Y2hhcnQ="), "{chart:?}");

    let broken = tools.execute("jira-readonly__broken", json!({})).await;
    assert!(broken.is_error && broken.content.contains("on fire"), "{broken:?}");
    pool.close();
}

#[tokio::test]
async fn unreachable_servers_fail_with_a_reason() {
    let pool = McpPool::default();
    let result = pool.open(&spec("http://127.0.0.1:1/mcp")).await;
    assert!(result.is_err());
}
